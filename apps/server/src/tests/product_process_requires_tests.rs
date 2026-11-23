//! `evidence-gated-transitions` 1.1 and 2.1 (REQ-EGT-002): a transition that `requires` a passed check does not run on an agent's
//! own report, and runs once the check has passed on every commit of the change. The scenario is the real Git Discovery flow:
//! published definition, imported change, REST start, real phase tasks and Agent Runs over the MCP route. Evidence comes only from
//! its producers: the Run lifecycle writes `agent.reported`, the REST check-run route a CI system uses writes `check.completed`,
//! and the commit is linked to the change by a traced `propose_file_change`.
use super::*;

    /// The checked-in lifecycle, so the test exercises the published document and not a copy of it.
    const CHECKED_IN: &str = include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml");

    /// The first stage gets an `after` phase, so its stage advances only when a later Run completes (after the agent's report exists).
    fn with_problem_after_phase(process: &str) -> String {
        let edited = process.replacen(
            "    adapter: discussion_intent\n    role: reader\n",
            "    adapter: discussion_intent\n    role: reader\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n",
            1,
        );
        assert_ne!(edited, process, "the after phase must apply to the real document");
        edited
    }

    /// The transition out of the first stage requires a passed `ci/unit`.
    fn with_problem_requires(process: &str) -> String {
        let edited = process.replacen(
            "  - id: problem_to_hypothesis\n    from: problem\n    to: hypothesis\n    kind: forward\n    condition: always\n",
            "  - id: problem_to_hypothesis\n    from: problem\n    to: hypothesis\n    kind: forward\n    condition: always\n    requires:\n      - kind: check_passed\n        context: ci/unit\n",
            1,
        );
        assert_ne!(edited, process, "the requirement must apply to the real document");
        edited
    }

    /// The transition out of the first stage requires passed `ci/unit` and `ci/lint`.
    fn with_two_requires(process: &str) -> String {
        let edited = process.replacen(
            "  - id: problem_to_hypothesis\n    from: problem\n    to: hypothesis\n    kind: forward\n    condition: always\n",
            "  - id: problem_to_hypothesis\n    from: problem\n    to: hypothesis\n    kind: forward\n    condition: always\n    requires:\n      - kind: check_passed\n        context: ci/unit\n      - kind: check_passed\n        context: ci/lint\n",
            1,
        );
        assert_ne!(edited, process, "the requirements must apply to the real document");
        edited
    }

    struct Gate {
        _repo_root: tempfile::TempDir,
        state: AppState,
        app: axum::Router,
        auth: String,
        repo_id: RepoId,
        change_id: Uuid,
        execution_id: Uuid,
        started: serde_json::Value,
        source_sha: String,
        /// `(phase, task, change of the task)` in phase order.
        phase_tasks: Vec<(String, Uuid, Uuid)>,
        agent_bearer: String,
        mcp_session: String,
    }

    impl Gate {
        /// Publishes `process` in a new repository, imports the change `requires-gate` and starts the process over REST.
        async fn start(process: String) -> Self {
            // Catalog slugs are unique per kind across organizations, so each test names its own and the process names them too.
            let tag = Uuid::new_v4().simple().to_string()[..12].to_owned();
            let (provider_slug, profile_slug, skillset_slug) = (format!("rg-provider-{tag}"), format!("rg-worker-{tag}"), format!("rg-notes-{tag}"));
            let process = process.replace("openai-compatible-explore-worker", &profile_slug).replace("requires-gate-notes", &skillset_slug);
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let org_id = common::OrgId::generate();
            state.organizations.create_organization(
                org_id, None, "Requires Gate",
                common::OrgSlug::new(format!("requires_gate_{}", Uuid::new_v4().simple())).unwrap(),
            ).await.unwrap();
            // The spec repository's organization is a System, so the imported change can be adopted over MCP.
            state.organizations.update_project_fields(org_id, metadata::OrgKind::System, None).await.unwrap();
            bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
            let repo_id = RepoId::generate();
            state.git_backend.create_repo(repo_id).await.unwrap();
            let disk_path = state.storage.repo_dir(repo_id);
            state.metadata.create_repository(
                repo_id,
                common::RepoPath::new(format!("requires-gate-{}", Uuid::new_v4().simple())).unwrap(),
                Some(org_id.as_uuid()), &disk_path.to_string_lossy(),
            ).await.unwrap();
            state.system_repositories.add(org_id, repo_id, metadata::SystemRepositoryRole::Spec).await.unwrap();
            let provider = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Provider, &provider_slug, &serde_json::json!({
                "display_name": "Requires gate provider", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1",
                "secret_ref": {"store": "kubernetes", "name": "requires-gate-key", "version": 1}, "external": false, "enabled": true,
            }), "alice").await.unwrap();
            let deployment = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Deployment, "requires-gate-deployment", &serde_json::json!({
                "provider": provider.slug, "model_id": "test-model", "compatibility_profile": "openai-chat-completions-v1",
                "capabilities": ["explore"], "max_concurrency": 1, "enabled": true,
            }), "alice").await.unwrap();
            let config_hash = model_catalog::verification_hash(&deployment.body, &provider.body);
            sqlx::query("INSERT INTO catalog_verification (entity_id, config_hash, ok, checks, checked_by, accepted_by, accepted_reason) VALUES ($1,$2,false,'[]'::jsonb,'alice','alice','test fixture')")
                .bind(deployment.id).bind(config_hash).execute(&state.db_pool).await.unwrap();
            let image = seed_image(&state.model_catalog, org_id.as_uuid()).await;
            let profile_id = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Profile, &profile_slug, &serde_json::json!({
                "ready": true, "capabilities": ["explore"], "isolation": "standard",
                "image": image, "service_account": "agent",
                "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256,
            }), "alice").await.unwrap();
            state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Assignment, &format!("rg-assignment-{tag}"), &serde_json::json!({
                "profile_id": profile_id.slug, "profile_version": 1,
                "scope": {"kind": "organization", "id": org_id.as_uuid()}, "effect": "allow", "enabled": true,
            }), "alice").await.unwrap();
            state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Runtime, &format!("rg-runtime-{tag}"), &serde_json::json!({
                "profile_id": profile_id.slug, "profile_version": 1, "role": "explore", "deployment": deployment.slug,
                "priority": 1, "max_concurrency": 1, "enabled": true,
            }), "alice").await.unwrap();
            state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Skillset, &skillset_slug, &serde_json::json!({
                "display_name": "Requires gate instructions", "notes": "REQUIRES-GATE-NOTE", "tools": ["mcp__semantic_search_specifications"],
            }), "alice").await.unwrap();

            let work = tempfile::tempdir().unwrap();
            let work_path = work.path().to_string_lossy().to_string();
            run_git(&["init", "--initial-branch=main"], &work_path).await;
            run_git(&["config", "user.email", "requires-gate@example.test"], &work_path).await;
            run_git(&["config", "user.name", "Requires Gate Test"], &work_path).await;
            let files = [
                ("openspec/processes/ai-product-lifecycle.yaml", process),
                ("openspec/changes/requires-gate/proposal.md", "# Requires gate\n".to_string()),
                ("openspec/changes/requires-gate/tasks.md", "- [ ] 1. Explore the imported specification\n".to_string()),
                ("openspec/changes/requires-gate/scope.yaml", format!("repositories:\n  - repo_id: {repo_id}\n")),
                ("openspec/changes/requires-gate/specs/demo/spec.md",
                    "## ADDED Requirements\n\n### Requirement: Gate\n<!-- id: REQ-RGT-001 -->\nThe stage MUST wait for a passed check.\n\n#### Scenario: Report only\n- **WHEN** only an agent report exists\n- **THEN** the stage stays\n".to_string()),
            ];
            for (path, content) in files {
                let target = work.path().join(path);
                std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                std::fs::write(target, content).unwrap();
            }
            run_git(&["add", "-A"], &work_path).await;
            run_git(&["commit", "-m", "publish requires gate specification"], &work_path).await;
            run_git(&["push", disk_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
            let source_sha = rev_parse(&work_path, "HEAD").await;
            let importer = spec_import::SpecImportDeps {
                git_backend: state.git_backend.clone(), system_repositories: state.system_repositories.clone(),
                metadata: state.metadata.clone(), model_catalog: state.model_catalog.clone(), store: (*state.spec).clone(),
            };
            let event = serde_json::to_vec(&events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: "0".repeat(40), new: source_sha.clone() }).unwrap();
            assert!(matches!(spec_import::import(&importer, &event).await, dlq::HandlerOutcome::Handled),
                "the imported process must be accepted as published (a definition the parser rejects fails here, not below)");
            let change_id: Uuid = sqlx::query_scalar("SELECT rc.id FROM repository_change rc JOIN spec_change c ON c.id = rc.spec_change_id WHERE c.repo_id = $1 AND c.slug = 'requires-gate'")
                .bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();

            let auth = authenticated_as(&state.db_pool, "alice").await;
            let app = build_app(state.clone());
            let (start_status, started) = post_json_as(&app, Some(&auth), &format!("/repos/{}/changes/{change_id}/product-process-executions", repo_id.as_uuid()), serde_json::json!({
                "process_slug": "ai-product-lifecycle", "idempotency_key": "requires-gate-start",
                "source_sha": source_sha, "instruction": "Investigate the pinned Git specification for this change.",
            })).await;
            assert_eq!(start_status, StatusCode::CREATED, "{started}");
            let execution_id = Uuid::parse_str(started["id"].as_str().unwrap()).unwrap();

            let phase_tasks: Vec<(String, Uuid, Uuid)> = sqlx::query_as(
                "SELECT phase.phase, phase.agent_task_id, task.repository_change_id
                   FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
                  WHERE phase.execution_id = $1 ORDER BY phase.phase_order",
            ).bind(execution_id).fetch_all(&state.db_pool).await.unwrap();
            let agent_pat = auth::pat::create_agent(&state.db_pool, "alice", "requires gate phase test", None).await.unwrap();
            let agent_bearer = format!("Bearer {}", agent_pat.token);
            let mcp_session = mcp_initialize(&app).await;
            Gate { _repo_root: repo_root, state, app, auth, repo_id, change_id, execution_id, started, source_sha, phase_tasks, agent_bearer, mcp_session }
        }

        async fn tool(&self, name: &str, arguments: serde_json::Value) -> serde_json::Value {
            mcp_call_tool(&self.app, &self.mcp_session, Some(&self.agent_bearer), name, arguments).await
        }

        async fn stage(&self) -> String {
            self.state.spec.list_product_process_executions(self.repo_id, self.change_id).await.unwrap()
                .into_iter().find(|item| item.id == self.execution_id).unwrap().current_stage_id
        }

        /// [`Gate::finish_run`], then `complete_task` over MCP; answers what it answered.
        async fn run_phase(&self, phase_name: &str, task_id: Uuid, task_change_id: Uuid) -> serde_json::Value {
            self.finish_run(phase_name, task_id, task_change_id).await;
            self.complete(task_id).await
        }

        /// Claims the task and runs a real Agent Run to `completed`. The main phase publishes its Explore result while its Run
        /// is running.
        async fn finish_run(&self, phase_name: &str, task_id: Uuid, task_change_id: Uuid) {
            let claimed = self.tool("claim_task", serde_json::json!({"repo_id": self.repo_id.as_uuid(), "task_id": task_id})).await;
            assert!(claimed["result"]["structuredContent"]["id"].is_string(), "{phase_name} task claim: {claimed}");
            let created = self.tool("create_agent_run", serde_json::json!({
                "repo_id": self.repo_id.as_uuid(), "harness": format!("requires-gate-{phase_name}"),
                "agent_task_id": task_id, "repository_change_id": task_change_id,
            })).await;
            let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create {phase_name} Run: {created}"))).unwrap();
            let running = self.tool("transition_agent_run", serde_json::json!({
                "repo_id": self.repo_id.as_uuid(), "run_id": run_id, "status": "running", "summary": format!("{phase_name} started"),
            })).await;
            assert_eq!(running["result"]["structuredContent"]["status"], "running", "{running}");
            if phase_name == "main" {
                let published = self.tool("publish_explore_result", serde_json::json!({
                    "repo_id": self.repo_id.as_uuid(), "agent_run_id": run_id,
                    "answer": "The imported proposal contains the investigated problem statement.", "grounded": true,
                    "sources": [{"tool":"mcp__semantic_search_files", "kind":"file", "reference":"openspec/changes/requires-gate/proposal.md", "revision":self.source_sha}],
                    "tool_calls": [{"round":1, "name":"mcp__semantic_search_files", "arguments":{"query":"problem statement"}, "ok":true, "sources":1}],
                })).await;
                assert!(published["result"]["structuredContent"].is_object(), "main phase publishes a real typed result: {published}");
            }
            let finished = self.tool("transition_agent_run", serde_json::json!({
                "repo_id": self.repo_id.as_uuid(), "run_id": run_id, "status": "completed",
                "summary": format!("{phase_name} finished"), "outcome": "success",
            })).await;
            assert_eq!(finished["result"]["structuredContent"]["status"], "completed", "{finished}");
        }

        async fn complete(&self, task_id: Uuid) -> serde_json::Value {
            self.tool("complete_task", serde_json::json!({"repo_id": self.repo_id.as_uuid(), "task_id": task_id})).await
        }

        /// `complete_task` over the REST route, as the same principal that claimed the task.
        async fn complete_rest(&self, task_id: Uuid) -> (StatusCode, serde_json::Value) {
            post_json_as(&self.app, Some(&self.auth), &format!("/repos/{}/tasks/{task_id}/complete", self.repo_id.as_uuid()), serde_json::json!({})).await
        }

        /// Links one commit to the change the way an agent does: the change's adopted task, a Run bound to it, and a traced
        /// `propose_file_change`, which records the commit in `agent_provenance`.
        async fn link_commit(&self, branch: &str) -> String {
            let repo = self.repo_id.as_uuid();
            let system_id: Uuid = sqlx::query_scalar("SELECT system_id FROM spec_change WHERE repo_id = $1 AND slug = 'requires-gate'")
                .bind(repo).fetch_one(&self.state.db_pool).await.unwrap();
            let adopted = self.tool("adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "requires-gate", "repo_id": repo})).await;
            let task_id = adopted["result"]["structuredContent"]["tasks"][0]["id"].as_str().unwrap_or_else(|| panic!("adopt: {adopted}")).to_owned();
            let claimed = self.tool("claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await;
            assert!(claimed["result"]["structuredContent"]["id"].is_string(), "{claimed}");
            let run = self.tool("create_agent_run", serde_json::json!({"repo_id": repo, "harness": "requires-gate-code", "repository_change_id": self.change_id, "agent_task_id": task_id})).await;
            let run = &run["result"]["structuredContent"];
            let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("code Run: {run}")));
            let proposed = mcp_call_tool(&self.app, &self.mcp_session, Some(&grant), "propose_file_change", serde_json::json!({
                "repo_id": repo, "new_branch": branch, "files": [{"path": "app/src/gate.rs", "content": format!("// {branch}\n")}],
                "message": "requires gate code", "author_name": "A", "author_email": "a@example.com",
                "agent_run_id": run["id"], "repository_change_id": self.change_id, "agent_task_id": task_id,
            })).await;
            let sha = proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("propose: {proposed}")).to_owned();
            let linked: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_provenance WHERE repo_id = $1 AND repository_change_id = $2 AND commit_sha = $3)")
                .bind(repo).bind(self.change_id).bind(&sha).fetch_one(&self.state.db_pool).await.unwrap();
            assert!(linked, "the traced write links its commit to the change");
            sha
        }

        /// Another commit of the task that wrote `sha`, on a new branch: the way an MR's head moves in this harness.
        async fn push_next_commit(&self, after_sha: &str, branch: &str) -> String {
            let repo = self.repo_id.as_uuid();
            let task_id: Uuid = sqlx::query_scalar("SELECT agent_task_id FROM agent_provenance WHERE repo_id = $1 AND commit_sha = $2 AND agent_task_id IS NOT NULL LIMIT 1")
                .bind(repo).bind(after_sha).fetch_one(&self.state.db_pool).await.unwrap();
            let run = self.tool("create_agent_run", serde_json::json!({"repo_id": repo, "harness": "requires-gate-code", "repository_change_id": self.change_id, "agent_task_id": task_id})).await;
            let run = &run["result"]["structuredContent"];
            let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("code Run: {run}")));
            let proposed = mcp_call_tool(&self.app, &self.mcp_session, Some(&grant), "propose_file_change", serde_json::json!({
                "repo_id": repo, "new_branch": branch, "files": [{"path": "app/src/gate.rs", "content": format!("// {branch}\n")}],
                "message": "requires gate code, next", "author_name": "A", "author_email": "a@example.com",
                "agent_run_id": run["id"], "repository_change_id": self.change_id, "agent_task_id": task_id,
            })).await;
            proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("propose: {proposed}")).to_owned()
        }

        /// [`Gate::push_next_commit`] built on `after_sha`: the new commit has it as its parent, so the branch is a merge request head
        /// that contains the earlier commit.
        async fn push_commit_on(&self, after_sha: &str, branch: &str) -> String {
            let repo = self.repo_id.as_uuid();
            let task_id: Uuid = sqlx::query_scalar("SELECT agent_task_id FROM agent_provenance WHERE repo_id = $1 AND commit_sha = $2 AND agent_task_id IS NOT NULL LIMIT 1")
                .bind(repo).bind(after_sha).fetch_one(&self.state.db_pool).await.unwrap();
            let run = self.tool("create_agent_run", serde_json::json!({"repo_id": repo, "harness": "requires-gate-code", "repository_change_id": self.change_id, "agent_task_id": task_id})).await;
            let run = &run["result"]["structuredContent"];
            let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("code Run: {run}")));
            let proposed = mcp_call_tool(&self.app, &self.mcp_session, Some(&grant), "propose_file_change", serde_json::json!({
                "repo_id": repo, "new_branch": branch, "base_ref": after_sha, "files": [{"path": "app/src/gate.rs", "content": format!("// {branch}\n")}],
                "message": "requires gate code, on top", "author_name": "A", "author_email": "a@example.com",
                "agent_run_id": run["id"], "repository_change_id": self.change_id, "agent_task_id": task_id,
            })).await;
            proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("propose: {proposed}")).to_owned()
        }

        /// A Run bound to the task that wrote `commit`, with the arguments of a traced write and its bearer: what an agent has when it
        /// opens a merge request or appends to its branch.
        async fn traced_as_run(&self, commit: &str) -> (String, serde_json::Value) {
            let repo = self.repo_id.as_uuid();
            let task_id: Uuid = sqlx::query_scalar("SELECT agent_task_id FROM agent_provenance WHERE repo_id = $1 AND commit_sha = $2 AND agent_task_id IS NOT NULL LIMIT 1")
                .bind(repo).bind(commit).fetch_one(&self.state.db_pool).await.unwrap();
            let run = self.tool("create_agent_run", serde_json::json!({"repo_id": repo, "harness": "requires-gate-code", "repository_change_id": self.change_id, "agent_task_id": task_id})).await;
            let run = &run["result"]["structuredContent"];
            let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("code Run: {run}")));
            (grant, serde_json::json!({
                "repo_id": repo, "author_name": "A", "author_email": "a@example.com",
                "agent_run_id": run["id"], "repository_change_id": self.change_id, "agent_task_id": task_id,
            }))
        }

        /// Opens the merge request of `branch` the way an agent does, over MCP with its Run, so the request is the caller's own.
        async fn open_merge_request_of(&self, branch: &str, commit: &str) -> Uuid {
            let (grant, mut args) = self.traced_as_run(commit).await;
            args["source_branch"] = serde_json::json!(branch);
            args["target_branch"] = serde_json::json!("main");
            args["title"] = serde_json::json!("Review covers ancestors");
            let opened = mcp_call_tool(&self.app, &self.mcp_session, Some(&grant), "open_merge_request", args).await;
            let id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("open_merge_request: {opened}"));
            Uuid::parse_str(id).unwrap()
        }

        /// Appends a commit to the branch of the caller's open merge request through `update_branch`, the way an agent adds work to it.
        async fn append_to_branch(&self, branch: &str, tip: &str) -> String {
            let (grant, mut args) = self.traced_as_run(tip).await;
            args["update_branch"] = serde_json::json!(branch);
            args["expected_old_sha"] = serde_json::json!(tip);
            args["files"] = serde_json::json!([{"path": "app/src/gate.rs", "content": format!("// appended after {tip}\n")}]);
            args["message"] = serde_json::json!("requires gate code, appended");
            let appended = mcp_call_tool(&self.app, &self.mcp_session, Some(&grant), "propose_file_change", args).await;
            appended["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("update_branch: {appended}")).to_owned()
        }

        /// Reports a completed check through the REST route a CI system uses.
        async fn post_check(&self, sha: &str, conclusion: &str) {
            self.post_check_in("ci/unit", sha, conclusion).await;
        }

        async fn post_check_in(&self, context: &str, sha: &str, conclusion: &str) {
            let (status, body) = post_json_as(&self.app, Some(&self.auth), &format!("/repos/{}/commits/{sha}/check-runs", self.repo_id.as_uuid()),
                serde_json::json!({ "context": context, "status": "completed", "conclusion": conclusion, "details_json": {} })).await;
            assert!(status.is_success(), "{status} {body}");
        }

        /// The answer to "why is this transition allowed or not", as the caller `auth` gets it.
        async fn explain_as(&self, auth: Option<&str>, transition: &str) -> (StatusCode, serde_json::Value) {
            get_json_as(&self.app, auth, &format!("/repos/{}/changes/{}/product-process-executions/{}/transitions/{transition}/explanation",
                self.repo_id.as_uuid(), self.change_id, self.execution_id)).await
        }
    }

    #[tokio::test]
    async fn an_agent_report_does_not_advance_a_stage_whose_transition_requires_a_passed_check() {
        let gate = Gate::start(with_problem_requires(&with_problem_after_phase(CHECKED_IN))).await;
        assert_eq!(gate.started["definition"]["transitions"][0]["requires"][0]["context"], "ci/unit", "the pinned definition carries the requirement");
        assert_eq!(gate.phase_tasks.iter().map(|(phase, _, _)| phase.as_str()).collect::<Vec<_>>(), ["main", "after"]);

        let mut last_completion = serde_json::Value::Null;
        for (phase_name, task_id, task_change_id) in &gate.phase_tasks {
            last_completion = gate.run_phase(phase_name, *task_id, *task_change_id).await;
            if phase_name == "main" {
                assert!(last_completion["result"]["structuredContent"]["id"].is_string(), "{last_completion}");
                assert_eq!(gate.stage().await, "problem", "the after phase is still pending");
            }
        }

        // Precondition, read from the API and not assumed: the change has Evidence, it is the agent's own report, and
        // nothing in it satisfies a check. A row inserted by hand would make this test prove nothing about the producers.
        let (evidence_status, evidence) = get_json_as(&gate.app, Some(&gate.auth), &format!("/repos/{}/evidence?limit=200", gate.repo_id.as_uuid())).await;
        assert_eq!(evidence_status, StatusCode::OK, "{evidence}");
        let rows = evidence["evidence"].as_array().expect("evidence list");
        assert!(rows.iter().any(|row| row["predicate_type"] == "agent.reported"), "the Run lifecycle wrote an agent report: {evidence}");
        assert!(rows.iter().all(|row| row["satisfies"].as_array().is_some_and(Vec::is_empty)),
            "no row of this change satisfies a check or a validation: {evidence}");

        assert_eq!(gate.stage().await, "problem",
            "an agent report must not run a transition that requires a passed check ci/unit; completion answered: {last_completion}");
        assert!(last_completion.to_string().contains("ci/unit"),
            "the answer names the unmet requirement: {last_completion}");
    }

    /// 2.1, the after-phase site: a check that passed on the change's commit opens the transition when the completion is asked again;
    /// a later red check on the same commit closes it again, and the task, phase and visit stay as they were between the attempts.
    #[tokio::test]
    async fn a_passed_check_opens_the_transition_on_the_next_completion_and_a_later_red_one_closes_it_again() {
        let gate = Gate::start(with_problem_requires(&with_problem_after_phase(CHECKED_IN))).await;
        let sha = gate.link_commit("agent/requires-gate/after").await;
        let (_, main_task, main_change) = gate.phase_tasks[0].clone();
        let (_, after_task, after_change) = gate.phase_tasks[1].clone();
        gate.run_phase("main", main_task, main_change).await;

        let refused = gate.run_phase("after", after_task, after_change).await;
        assert!(refused.to_string().contains(&format!("check_passed ci/unit (no statement on {sha})")), "the refusal names the requirement and the commit: {refused}");
        assert_eq!(gate.stage().await, "problem");
        let held: (String, String, String) = sqlx::query_as(
            "SELECT task.status, phase.status,
                    (SELECT state FROM product_process_stage_visit WHERE execution_id = phase.execution_id AND stage_id = 'problem' ORDER BY visit_number DESC, event_number DESC LIMIT 1)
               FROM agent_task task JOIN product_process_phase_invocation phase ON phase.agent_task_id = task.id WHERE task.id = $1",
        ).bind(after_task).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_eq!(held, ("done".to_owned(), "succeeded".to_owned(), "running".to_owned()),
            "the refusal leaves the finished work finished and the visit open, with nothing half-written");

        gate.post_check(&sha, "success").await;
        gate.post_check(&sha, "failure").await;
        let (retry_status, still_refused) = gate.complete_rest(after_task).await;
        assert_eq!(retry_status, StatusCode::CONFLICT, "a REST retry answers the refusal, not the done task: {still_refused}");
        assert!(still_refused.to_string().contains(&format!("check_passed ci/unit (not passed on {sha}")), "the later red check decides: {still_refused}");
        assert_eq!(gate.stage().await, "problem", "a green check followed by a red one does not open the transition");

        gate.post_check(&sha, "success").await;
        gate.complete(after_task).await;
        assert_eq!(gate.stage().await, "hypothesis", "the passed check on the change's only commit opens the transition");
    }

    /// The event a recorded check writes decides the waiting transition again, without another completion: a red check leaves the
    /// stage, a green one opens it. The event is the one the real producer wrote in the transaction of the check; only the Kafka hop
    /// between the outbox and the consumer is skipped, and the payload handed to the consumer is the outbox row itself.
    #[tokio::test]
    async fn a_recorded_check_decides_the_waiting_transition_again_without_another_completion() {
        let gate = Gate::start(with_problem_requires(&with_problem_after_phase(CHECKED_IN))).await;
        let sha = gate.link_commit("agent/requires-gate/event").await;
        for (phase_name, task_id, task_change_id) in gate.phase_tasks.clone() {
            gate.run_phase(&phase_name, task_id, task_change_id).await;
        }
        assert_eq!(gate.stage().await, "problem", "the transition waits for ci/unit");

        let deliver_last_event = || async {
            let payload: serde_json::Value = sqlx::query_scalar(
                "SELECT payload FROM outbox WHERE repo_id = $1 AND topic = $2 AND event_key = $3 ORDER BY created_at DESC, id DESC LIMIT 1",
            ).bind(gate.repo_id.as_uuid()).bind(events::EVIDENCE_RECORDED_TOPIC).bind(&sha).fetch_one(&gate.state.db_pool).await
                .expect("the recorded check wrote its evidence event");
            assert_eq!(payload["sha"], sha.as_str(), "{payload}");
            let outcome = crate::product_process_evidence::handle(&serde_json::to_vec(&payload).unwrap(), &gate.state.spec).await;
            assert!(matches!(outcome, dlq::HandlerOutcome::Handled), "the consumer handles the event");
        };

        gate.post_check(&sha, "failure").await;
        deliver_last_event().await;
        assert_eq!(gate.stage().await, "problem", "a red check keeps the transition closed");

        gate.post_check(&sha, "success").await;
        deliver_last_event().await;
        assert_eq!(gate.stage().await, "hypothesis", "the green check opens the transition through its event alone");

        deliver_last_event().await;
        assert_eq!(gate.stage().await, "hypothesis", "a redelivered event changes nothing");
    }

    /// 2.1, the site without an after phase: the Explore result is kept, the stage waits, and the completion of the main phase is
    /// where the transition is refused and later decided again.
    #[tokio::test]
    async fn without_an_after_phase_the_explore_result_is_kept_and_the_main_completion_decides_the_transition() {
        let gate = Gate::start(with_problem_requires(CHECKED_IN)).await;
        assert_eq!(gate.phase_tasks.iter().map(|(phase, _, _)| phase.as_str()).collect::<Vec<_>>(), ["main"]);
        let sha = gate.link_commit("agent/requires-gate/main").await;
        let (_, main_task, main_change) = gate.phase_tasks[0].clone();

        let refused = gate.run_phase("main", main_task, main_change).await;
        let results: i64 = sqlx::query_scalar("SELECT count(*) FROM product_process_discovery_result WHERE execution_id = $1")
            .bind(gate.execution_id).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_eq!(results, 1, "the Explore result is kept although the transition waits");
        assert_eq!(gate.stage().await, "problem", "publication does not run a transition whose requirement is open");
        assert!(refused.to_string().contains(&format!("check_passed ci/unit (no statement on {sha})")), "the main completion names the requirement: {refused}");

        gate.post_check(&sha, "success").await;
        gate.complete(main_task).await;
        assert_eq!(gate.stage().await, "hypothesis", "the passed check opens the transition on the next completion of the main phase");
    }

    /// 2.1, the human review site: an approved review and finished after hooks do not run `review_resolved` while its check is open.
    #[tokio::test]
    async fn an_approved_review_does_not_advance_while_the_required_check_is_open() {
        let process = with_problem_after_phase(CHECKED_IN)
            .replacen(
                "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n",
                "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n    agent:\n      profile_id: openai-compatible-explore-worker\n      profile_version: 1\n      backend: kubernetes_job\n",
                1,
            )
            .replacen(
                "    to: acceptance\n    kind: forward\n    condition: review_resolved\n    requires:\n      - kind: review_approved\n",
                "    to: acceptance\n    kind: forward\n    condition: review_resolved\n    requires:\n      - kind: review_approved\n      - kind: check_passed\n        context: ci/unit\n",
                1,
            );
        assert_eq!(process.matches("context: ci/unit").count(), 1, "only the review transition requires the check");
        assert!(process.contains("profile_version: 1\n      backend: kubernetes_job"), "the review stage has an agent for its hooks");
        let gate = Gate::start(process).await;
        let sha = gate.link_commit("agent/requires-gate/review").await;
        for (phase_name, task_id, task_change_id) in gate.phase_tasks.clone() {
            gate.run_phase(&phase_name, task_id, task_change_id).await;
        }
        assert_eq!(gate.stage().await, "hypothesis", "a transition without requires runs as before");

        // The stages between Discovery and review are observed, not advanced by code; the test enters review the way the existing
        // review hook test does, and everything after that is the real human decision and the real hook task.
        let repo = gate.repo_id.as_uuid();
        let mr_id = Uuid::new_v4();
        sqlx::query("UPDATE product_process_execution SET current_stage_id = 'review' WHERE id = $1").bind(gate.execution_id).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/requires-gate/review','Requires gate review','alice','open')")
            .bind(mr_id).bind(repo).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(gate.phase_tasks[0].1).bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        let (review_status, review) = post_json_as(&gate.app, Some(&gate.auth), &format!("/repos/{repo}/merge-requests/{mr_id}/reviews"), serde_json::json!({"state":"approved"})).await;
        assert_eq!(review_status, StatusCode::OK, "{review}");
        let review_id = Uuid::parse_str(review["id"].as_str().unwrap()).unwrap();
        assert!(gate.state.spec.queue_product_process_human_review_hooks(gate.execution_id, review_id, mr_id).await.unwrap(), "the approved review queues its hook");
        let (hook_task, hook_change): (Uuid, Uuid) = sqlx::query_as(
            "SELECT task.id, task.repository_change_id FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
              WHERE phase.execution_id = $1 AND phase.stage_id = 'review' AND phase.phase = 'after'",
        ).bind(gate.execution_id).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_ne!(hook_change, gate.change_id, "the hook task runs under another change, so the gate must read the execution's change");

        gate.finish_run("review-after", hook_task, hook_change).await;
        let (refused_status, refused) = gate.complete_rest(hook_task).await;
        assert_eq!(refused_status, StatusCode::CONFLICT, "the REST completion answers the refused transition: {refused}");
        let hook_status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1").bind(hook_task).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_eq!(hook_status, "done", "the hook's own work is finished although the transition waits");
        assert!(refused.to_string().contains(&format!("transition review_to_acceptance from review to acceptance waits for unmet requirements: check_passed ci/unit (no statement on {sha})")),
            "the review refusal names the transition and the requirement: {refused}");
        assert_eq!(gate.stage().await, "review");

        gate.post_check(&sha, "success").await;
        gate.complete(hook_task).await;
        assert_eq!(gate.stage().await, "acceptance", "the passed check opens the review transition on the next completion");
    }

    /// The transition out of review requires a Dev verification of the commit and a person's approval of the merge request head.
    fn with_review_requires(process: &str) -> String {
        let edited = process.replacen(
            "    to: acceptance\n    kind: forward\n    condition: review_resolved\n    requires:\n      - kind: review_approved\n",
            "    to: acceptance\n    kind: forward\n    condition: review_resolved\n    requires:\n      - kind: dev_verified\n      - kind: review_approved\n",
            1,
        );
        assert_ne!(edited, process, "the requirements must apply to the real document");
        edited
    }

    /// The transition out of the observed `dev_verification` stage requires a Dev verification the platform cannot apply there.
    fn with_dev_stage_requires(process: &str) -> String {
        // The checked-in document declares it since condition-to-requires; the helper keeps the call sites and proves it is there.
        assert!(process.contains("    to: review\n    kind: forward\n    condition: dev_verified\n    requires:\n      - kind: dev_verified\n"), "the requirement is in the real document");
        process.to_owned()
    }

    /// What the Dev verification producer writes (`dev_verification.completed`, evidence-producers 1.2), written the way it writes it.
    async fn record_dev_verification(gate: &Gate, sha: &str, status: &str, versions_match: bool) -> Uuid {
        metadata::evidence::record(&gate.state.db_pool, &metadata::evidence::NewEvidence {
            repo_id: gate.repo_id,
            subject_kind: metadata::evidence::SubjectKind::Commit,
            subject_ref: sha.to_owned(),
            predicate_type: "dev_verification.completed".to_owned(),
            predicate: serde_json::json!({ "status": status, "versions_match": versions_match, "session_id": Uuid::new_v4() }),
            produced_by_kind: metadata::evidence::ProducerKind::Execution,
            produced_by_id: Uuid::new_v4().to_string(),
            repository_change_id: Some(gate.change_id),
            agent_task_id: None,
        }).await.unwrap().id
    }

    #[tokio::test]
    async fn the_explanation_names_the_row_that_closes_a_requirement_and_the_gap_of_the_open_one() {
        let gate = Gate::start(with_two_requires(&with_problem_after_phase(CHECKED_IN))).await;
        let sha = gate.link_commit("agent/requires-gate/explain").await;
        gate.post_check_in("ci/unit", &sha, "success").await;

        let (status, answer) = gate.explain_as(Some(&gate.auth), "problem_to_hypothesis").await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!((answer["from"].as_str(), answer["to"].as_str(), answer["requirements_met"].as_bool()), (Some("problem"), Some("hypothesis"), Some(false)), "{answer}");
        assert_eq!(answer["enforcement"]["mode"], "enforced", "Discovery is advanced by code, so the requirements apply: {answer}");
        assert_eq!(answer["commits"], serde_json::json!([sha]));
        let [unit, lint] = &answer["requirements"].as_array().unwrap()[..] else { panic!("two requirements in the order of the definition: {answer}") };
        assert_eq!((unit["requirement"]["context"].as_str(), unit["closed"].as_bool()), (Some("ci/unit"), Some(true)), "{unit}");
        let row: (Uuid, String) = sqlx::query_as("SELECT id, predicate_type FROM evidence WHERE repo_id = $1 AND subject_ref = $2 AND predicate->>'context' = 'ci/unit'")
            .bind(gate.repo_id.as_uuid()).bind(&sha).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_eq!(unit["closed_by"][0]["evidence_id"], row.0.to_string(), "the closed requirement points at the row that closed it: {unit}");
        assert_eq!((unit["closed_by"][0]["commit"].as_str(), unit["closed_by"][0]["predicate_type"].as_str()), (Some(sha.as_str()), Some(row.1.as_str())));
        assert_eq!((lint["requirement"]["context"].as_str(), lint["closed"].as_bool()), (Some("ci/lint"), Some(false)), "{lint}");
        assert_eq!(lint["gaps"][0]["gap"], "no_statement", "the open requirement says what is missing: {lint}");
        assert_eq!(lint["gaps"][0]["commit"], sha.as_str());
        assert!(lint["closed_by"].as_array().unwrap().is_empty());

        // A red run of the open question is a different reason, and a later green one closes it.
        gate.post_check_in("ci/lint", &sha, "failure").await;
        let (_, red) = gate.explain_as(Some(&gate.auth), "problem_to_hypothesis").await;
        assert_eq!(red["requirements"][1]["gaps"][0]["gap"], "not_passed", "{red}");
        gate.post_check_in("ci/lint", &sha, "success").await;
        let (_, green) = gate.explain_as(Some(&gate.auth), "problem_to_hypothesis").await;
        assert_eq!(green["requirements_met"], true, "{green}");
        assert!(green["requirements"].as_array().unwrap().iter().all(|requirement| requirement["closed"] == true && requirement["gaps"].as_array().unwrap().is_empty()), "{green}");
        assert_eq!(gate.stage().await, "problem", "the explanation decides nothing: it only reads");
    }

    #[tokio::test]
    async fn the_explanation_of_an_observed_stage_says_its_requirements_are_not_applied() {
        let gate = Gate::start(CHECKED_IN.to_owned()).await;
        let sha = gate.link_commit("agent/requires-gate/observed").await;
        gate.post_check_in("architecture/conformance", &sha, "success").await;
        gate.post_check_in("spec/traceability", &sha, "success").await;

        let (status, answer) = gate.explain_as(Some(&gate.auth), "checks_to_dev_verification").await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["requirements"][0]["closed"], true, "the Evidence is still read and reported (architecture/conformance): {answer}");
        assert_eq!(answer["requirements"][1]["closed"], true, "the Evidence is still read and reported (spec/traceability): {answer}");
        assert_eq!(answer["enforcement"]["mode"], "observed", "the stage is derived from observed state: {answer}");
        let note = answer["enforcement"]["note"].as_str().unwrap();
        assert!(note.contains("stage checks is observed") && note.contains("not applied as a condition of advancing"), "the answer says the requirement does not gate the stage: {note}");
    }

    #[tokio::test]
    async fn the_explanation_needs_read_access_and_a_transition_of_the_pinned_definition() {
        let gate = Gate::start(with_problem_requires(CHECKED_IN)).await;
        let stranger = authenticated_as(&gate.state.db_pool, "no-acl-stranger").await;

        let (anonymous, _) = gate.explain_as(None, "problem_to_hypothesis").await;
        assert_eq!(anonymous, StatusCode::UNAUTHORIZED);
        let (denied, body) = gate.explain_as(Some(&stranger), "problem_to_hypothesis").await;
        assert_eq!(denied, StatusCode::FORBIDDEN, "a valid PAT without repository ACL must not read the explanation: {body}");
        let (missing, body) = gate.explain_as(Some(&gate.auth), "no_such_transition").await;
        assert_eq!(missing, StatusCode::NOT_FOUND, "{body}");

    }

    /// release-why-allowed REQ-RWA-001, REQ-RWA-002, REQ-RWA-004 (RWA-D5): the answer reads the commits, their Evidence and the pinned
    /// process of a change that is not merged yet, and it is read-only for a person with read access alone.
    #[tokio::test]
    async fn the_release_explanation_names_the_commits_the_evidence_and_every_transition_of_the_pinned_process() {
        let gate = Gate::start(CHECKED_IN.to_owned()).await;
        let sha = gate.link_commit("agent/requires-gate/release").await;
        gate.post_check_in("architecture/conformance", &sha, "success").await;
        let uri = format!("/repos/{}/changes/{}/release-explanation", gate.repo_id.as_uuid(), gate.change_id);

        let (status, answer) = get_json_as(&gate.app, Some(&gate.auth), &uri).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["merged"], false, "a change that is not merged still gets the answer, marked: {answer}");
        assert_eq!(answer["commits"][0]["commit"], sha.as_str(), "{answer}");
        assert_eq!(answer["commits"][0]["evidence"][0]["predicate_type"], "check.completed", "{answer}");
        assert_eq!(answer["executions"].as_array().unwrap().len(), 1, "{answer}");
        let transitions = answer["executions"][0]["transitions"].as_array().unwrap();
        assert_eq!(transitions.len(), 9, "every transition of the pinned definition is explained: {answer}");
        let checks = transitions.iter().find(|transition| transition["transition_id"] == "checks_to_dev_verification").unwrap();
        assert_eq!(checks["requirements"][0]["closed"], true, "{checks}");
        assert_eq!(checks["requirements"][1]["closed"], false, "the traceability check is not stated yet: {checks}");

        let stranger = authenticated_as(&gate.state.db_pool, "no-acl-release-stranger").await;
        assert_eq!(get_json_as(&gate.app, None, &uri).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(get_json_as(&gate.app, Some(&stranger), &uri).await.0, StatusCode::FORBIDDEN, "a valid PAT without repository ACL must not read the answer");
        let unknown = format!("/repos/{}/changes/{}/release-explanation", gate.repo_id.as_uuid(), Uuid::new_v4());
        assert_eq!(get_json_as(&gate.app, Some(&gate.auth), &unknown).await.0, StatusCode::NOT_FOUND);

        // REQ-RWA-005: the totals are named, and `limit` is read from the query.
        assert_eq!(answer["commits_total"], 1, "{answer}");
        assert_eq!(answer["merge_requests_total"], answer["merge_requests"].as_array().unwrap().len(), "{answer}");
        let (status, cut) = get_json_as(&gate.app, Some(&gate.auth), &format!("{uri}?limit=1")).await;
        assert_eq!((status, cut["commits"].as_array().map(Vec::len)), (StatusCode::OK, Some(1)), "{cut}");
        assert_eq!(get_json_as(&gate.app, Some(&gate.auth), &format!("{uri}?limit=0")).await.0, StatusCode::BAD_REQUEST, "a limit of 0 is refused");
    }

    /// release-why-allowed REQ-RWA-004: the MCP tool `explain_change_release` gives the answer REST gives, and a caller without the right
    /// to read the repository gets nothing.
    ///
    /// It was red on a master without the tool: `tools/call` answered an error for an unknown tool.
    #[tokio::test]
    async fn the_mcp_release_explanation_is_the_answer_of_rest_and_refuses_a_stranger() {
        let gate = Gate::start(CHECKED_IN.to_owned()).await;
        let sha = gate.link_commit("agent/requires-gate/release-mcp").await;
        gate.post_check_in("architecture/conformance", &sha, "success").await;
        let uri = format!("/repos/{}/changes/{}/release-explanation", gate.repo_id.as_uuid(), gate.change_id);
        let (status, rest) = get_json_as(&gate.app, Some(&gate.auth), &uri).await;
        assert_eq!(status, StatusCode::OK, "{rest}");

        let arguments = serde_json::json!({ "repo_id": gate.repo_id.as_uuid(), "repository_change_id": gate.change_id });
        let mcp = output(&gate.tool("explain_change_release", arguments.clone()).await);
        assert_eq!(mcp, rest, "REST and MCP give one answer");
        assert_eq!(mcp["commits"][0]["evidence"][0]["predicate_type"], "check.completed", "{mcp}");

        let stranger = auth::pat::create(&gate.state.db_pool, &format!("release-stranger-{}", Uuid::new_v4()), "a stranger", None).await.unwrap().token;
        let denied = mcp_call_tool(&gate.app, &gate.mcp_session, Some(&format!("Bearer {stranger}")), "explain_change_release", arguments).await;
        assert!(denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true), "{denied}");
        assert!(!denied.to_string().contains("check.completed"), "the refusal carries no evidence: {denied}");
    }

    /// release-why-allowed REQ-RWA-005: the MCP tool takes the same `limit` as REST and names the totals.
    ///
    /// It was red on a tool without the parameter: the answer carried both commits.
    #[tokio::test]
    async fn the_mcp_release_explanation_takes_a_limit() {
        let gate = Gate::start(CHECKED_IN.to_owned()).await;
        let first = gate.link_commit("agent/requires-gate/release-limit-a").await;
        let last = gate.push_next_commit(&first, "agent/requires-gate/release-limit-b").await;
        let arguments = |limit: serde_json::Value| serde_json::json!({ "repo_id": gate.repo_id.as_uuid(), "repository_change_id": gate.change_id, "limit": limit });

        let cut = output(&gate.tool("explain_change_release", arguments(serde_json::json!(1))).await);
        assert_eq!(cut["commits"].as_array().map(Vec::len), Some(1), "{cut}");
        assert_eq!(cut["commits"][0]["commit"], last.as_str(), "the last commit is kept: {cut}");
        assert_eq!(cut["commits_total"], 2, "the total names the whole list: {cut}");
        let whole = output(&gate.tool("explain_change_release", arguments(serde_json::Value::Null)).await);
        assert_eq!(whole["commits"].as_array().map(Vec::len), Some(2), "{whole}");
    }

    /// evidence-producers REQ-EVP-002, task 1.3: every reviewer decision on a merge request is also a statement about the
    /// commit that was the MR's head when it was made. A decision on a later head is a new row; nothing earlier is replaced,
    /// although `mr_review` itself keeps one row per reviewer.
    #[tokio::test]
    async fn a_review_decision_is_a_statement_about_the_head_it_was_made_on() {
        let gate = Gate::start(CHECKED_IN.to_string()).await;
        let first = gate.link_commit("agent/requires-gate/review-a").await;
        let repo = gate.repo_id.as_uuid();
        let mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/requires-gate/review-a','Review evidence','alice','open')")
            .bind(mr_id).bind(repo).execute(&gate.state.db_pool).await.unwrap();
        let review_uri = format!("/repos/{repo}/merge-requests/{mr_id}/reviews");
        let statements = |sha: String| { let pool = gate.state.db_pool.clone(); async move {
            sqlx::query_as::<_, (serde_json::Value,)>("SELECT predicate FROM evidence WHERE repo_id = $1 AND subject_kind = 'commit' AND subject_ref = $2 AND predicate_type = 'review.submitted' ORDER BY produced_at, id")
                .bind(repo).bind(sha).fetch_all(&pool).await.unwrap().into_iter().map(|(predicate,)| predicate).collect::<Vec<_>>()
        } };

        let (status, review) = post_json_as(&gate.app, Some(&gate.auth), &review_uri, serde_json::json!({"state": "approved"})).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        let reviewer = review["reviewer_subject"].as_str().unwrap().to_string();
        let on_first = statements(first.clone()).await;
        assert_eq!(on_first.len(), 1, "an approval on the head leaves one statement about it: {on_first:?}");
        assert_eq!((on_first[0]["state"].as_str(), on_first[0]["author_kind"].as_str(), on_first[0]["reviewer"].as_str()), (Some("approved"), Some("human"), Some(reviewer.as_str())), "{on_first:?}");
        assert_eq!(on_first[0]["mr_id"].as_str(), Some(mr_id.to_string().as_str()));

        // The same reviewer changes their mind on the same head: a second row, the first one untouched.
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &review_uri, serde_json::json!({"state": "changes_requested"})).await;
        assert_eq!(status, StatusCode::OK);
        let states = |rows: &[serde_json::Value]| rows.iter().map(|row| row["state"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(states(&statements(first.clone()).await), ["approved", "changes_requested"], "a resubmission adds a row, it does not replace one");
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM mr_review WHERE mr_id = $1").bind(mr_id).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_eq!(kept, 1, "control: the review table still keeps one row per reviewer");

        // The head moves; the decision made after that is about the new head, and the old head's rows do not change.
        let second = gate.push_next_commit(&first, "agent/requires-gate/review-b").await;
        assert_ne!(first, second);
        sqlx::query("UPDATE merge_request SET source_branch = 'agent/requires-gate/review-b' WHERE id = $1").bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        assert!(statements(second.clone()).await.is_empty(), "a head nobody decided on has no statement: reading does not write one");
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &review_uri, serde_json::json!({"state": "approved"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(states(&statements(second.clone()).await), ["approved"], "the new head has its own statement");
        // The agent gateway's tool is the other way to decide, and it writes the same statement.
        let tool = gate.tool("submit_review", serde_json::json!({"repo_id": repo, "mr_id": mr_id, "state": "changes_requested"})).await;
        assert!(tool["result"]["structuredContent"]["id"].is_string(), "{tool}");
        assert_eq!(states(&statements(second.clone()).await), ["approved", "changes_requested"], "the tool's decision is a statement about the head too");
        let kinds = statements(second).await.iter().map(|row| row["author_kind"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(kinds, ["human", "agent"], "the statement names who decided: a person over REST, an agent through its token");
        assert_eq!(states(&statements(first).await), ["approved", "changes_requested"], "the old head's statements are as they were");
    }

    /// evidence-producers REQ-EVP-003, task 2.2: on the transition after review, a person's approval alone does not advance the process
    /// while a Dev verification is missing; the refusal names the requirement; after the verification the next completion advances it, and the
    /// explanation points at the rows that closed each requirement.
    #[tokio::test]
    async fn an_approved_review_waits_for_the_dev_verification_and_the_explanation_names_both_rows() {
        let process = with_review_requires(&with_problem_after_phase(CHECKED_IN))
            .replacen(
                "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n",
                "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n    agent:\n      profile_id: openai-compatible-explore-worker\n      profile_version: 1\n      backend: kubernetes_job\n",
                1,
            );
        assert!(process.contains("profile_version: 1\n      backend: kubernetes_job"), "the review stage has an agent for its hooks");
        let gate = Gate::start(process).await;
        let sha = gate.link_commit("agent/requires-gate/review-kinds").await;
        for (phase_name, task_id, task_change_id) in gate.phase_tasks.clone() {
            gate.run_phase(&phase_name, task_id, task_change_id).await;
        }
        let repo = gate.repo_id.as_uuid();
        let mr_id = Uuid::new_v4();
        sqlx::query("UPDATE product_process_execution SET current_stage_id = 'review' WHERE id = $1").bind(gate.execution_id).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/requires-gate/review-kinds','Requires kinds review','alice','open')")
            .bind(mr_id).bind(repo).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(gate.phase_tasks[0].1).bind(mr_id).execute(&gate.state.db_pool).await.unwrap();

        // A person approves over the real route: that writes review.submitted on the head, and nothing else yet.
        let (review_status, review) = post_json_as(&gate.app, Some(&gate.auth), &format!("/repos/{repo}/merge-requests/{mr_id}/reviews"), serde_json::json!({"state":"approved"})).await;
        assert_eq!(review_status, StatusCode::OK, "{review}");
        let review_id = Uuid::parse_str(review["id"].as_str().unwrap()).unwrap();
        assert!(gate.state.spec.queue_product_process_human_review_hooks(gate.execution_id, review_id, mr_id).await.unwrap(), "the approved review queues its hook");
        let (hook_task, hook_change): (Uuid, Uuid) = sqlx::query_as(
            "SELECT task.id, task.repository_change_id FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
              WHERE phase.execution_id = $1 AND phase.stage_id = 'review' AND phase.phase = 'after'",
        ).bind(gate.execution_id).fetch_one(&gate.state.db_pool).await.unwrap();
        gate.finish_run("review-after", hook_task, hook_change).await;

        let (refused_status, refused) = gate.complete_rest(hook_task).await;
        assert_eq!(refused_status, StatusCode::CONFLICT, "{refused}");
        let text = refused.to_string();
        assert!(text.contains(&format!("transition review_to_acceptance from review to acceptance waits for unmet requirements: dev_verified (no statement on {sha})")), "the refusal names the open requirement and only that one: {refused}");
        assert!(!text.contains("review_approved"), "the person's approval already closes its requirement: {refused}");
        assert_eq!(gate.stage().await, "review");

        // The explanation of the waiting transition: review_approved closed by the approval row, dev_verified open with its gap.
        let (status, waiting) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(status, StatusCode::OK, "{waiting}");
        assert_eq!((waiting["requirements_met"].as_bool(), waiting["enforcement"]["mode"].as_str()), (Some(false), Some("enforced")), "{waiting}");
        let [dev_req, review_req] = &waiting["requirements"].as_array().unwrap()[..] else { panic!("two requirements in the order of the definition: {waiting}") };
        assert_eq!((dev_req["requirement"]["kind"].as_str(), dev_req["closed"].as_bool(), dev_req["gaps"][0]["gap"].as_str()), (Some("dev_verified"), Some(false), Some("no_statement")), "{dev_req}");
        let approval: Uuid = sqlx::query_scalar("SELECT id FROM evidence WHERE repo_id = $1 AND subject_ref = $2 AND predicate_type = 'review.submitted'").bind(repo).bind(&sha).fetch_one(&gate.state.db_pool).await.unwrap();
        assert_eq!((review_req["requirement"]["kind"].as_str(), review_req["closed"].as_bool()), (Some("review_approved"), Some(true)), "{review_req}");
        assert_eq!((review_req["closed_by"][0]["evidence_id"].as_str(), review_req["closed_by"][0]["predicate_type"].as_str()), (Some(approval.to_string().as_str()), Some("review.submitted")), "{review_req}");

        // A verification that found another version does not close it: a different gap, the same refusal.
        let contaminated = record_dev_verification(&gate, &sha, "contaminated", false).await;
        let (_, red) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!((red["requirements"][0]["gaps"][0]["gap"].as_str(), red["requirements"][0]["gaps"][0]["evidence_id"].as_str()), (Some("not_passed"), Some(contaminated.to_string().as_str())), "{red}");

        // A verified stand closes it; the explanation names both rows; the next completion advances.
        let verified = record_dev_verification(&gate, &sha, "succeeded", true).await;
        let (_, green) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(green["requirements_met"], true, "{green}");
        assert_eq!(green["requirements"][0]["closed_by"][0]["evidence_id"], verified.to_string(), "{green}");
        assert_eq!(green["requirements"][1]["closed_by"][0]["evidence_id"], approval.to_string(), "{green}");
        assert_eq!(gate.stage().await, "review", "the explanation decides nothing");
        gate.complete(hook_task).await;
        assert_eq!(gate.stage().await, "acceptance", "with the verification recorded, the next completion advances the process");
    }

    /// condition-to-requires REQ-CTR-009, task 2.3: the checked-in definition itself, with no requirement added by the test, holds the
    /// human review at `review_to_acceptance` until a person's approval of the head stands, and the stage that is only observed is not held.
    #[tokio::test]
    async fn the_checked_in_definition_holds_the_review_until_a_person_approved_the_head() {
        let process = with_problem_after_phase(CHECKED_IN).replacen(
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n",
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n    agent:\n      profile_id: openai-compatible-explore-worker\n      profile_version: 1\n      backend: kubernetes_job\n",
            1,
        );
        assert!(process.contains("condition: review_resolved\n    requires:\n      - kind: review_approved\n"), "the requirement comes from the checked-in document, not from the test");
        let gate = Gate::start(process).await;
        let sha = gate.link_commit("agent/requires-gate/real-review").await;
        // The change has a second commit that the person has not looked at: the requirement is closed only when it is closed on every one.
        let later = gate.push_next_commit(&sha, "agent/requires-gate/real-review-later").await;
        for (phase_name, task_id, task_change_id) in gate.phase_tasks.clone() {
            gate.run_phase(&phase_name, task_id, task_change_id).await;
        }
        let repo = gate.repo_id.as_uuid();
        let mr_id = Uuid::new_v4();
        sqlx::query("UPDATE product_process_execution SET current_stage_id = 'review' WHERE id = $1").bind(gate.execution_id).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/requires-gate/real-review','Real review','alice','open')")
            .bind(mr_id).bind(repo).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(gate.phase_tasks[0].1).bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        let uri = format!("/repos/{repo}/merge-requests/{mr_id}/reviews");

        // A person approves the head they reviewed, which queues the hook of the review.
        let (status, review) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state":"approved"})).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        let review_id = Uuid::parse_str(review["id"].as_str().unwrap()).unwrap();
        assert!(gate.state.spec.queue_product_process_human_review_hooks(gate.execution_id, review_id, mr_id).await.unwrap());
        let (hook_task, hook_change): (Uuid, Uuid) = sqlx::query_as(
            "SELECT task.id, task.repository_change_id FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
              WHERE phase.execution_id = $1 AND phase.stage_id = 'review' AND phase.phase = 'after'",
        ).bind(gate.execution_id).fetch_one(&gate.state.db_pool).await.unwrap();
        gate.finish_run("review-after", hook_task, hook_change).await;

        // The approval is durable, but it is about the first commit only: the later one has no statement, and the transition waits.
        let (refused_status, refused) = gate.complete_rest(hook_task).await;
        assert_eq!(refused_status, StatusCode::CONFLICT, "{refused}");
        let text = refused.to_string();
        assert!(text.contains("transition review_to_acceptance from review to acceptance waits for unmet requirements: review_approved"), "the refusal names the transition and the requirement: {refused}");
        assert!(text.contains(&later), "and the commit nobody approved: {refused}");
        assert_eq!(gate.stage().await, "review");
        let (_, waiting) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!((waiting["requirements_met"].as_bool(), waiting["enforcement"]["mode"].as_str()), (Some(false), Some("enforced")), "{waiting}");

        // The person approves the head that is now the later commit: the requirement is closed on both, and the next completion advances.
        sqlx::query("UPDATE merge_request SET source_branch = 'agent/requires-gate/real-review-later' WHERE id = $1").bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state":"approved"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, met) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!((met["requirements_met"].as_bool(), met["enforcement"]["mode"].as_str()), (Some(true), Some("enforced")), "{met}");
        gate.complete(hook_task).await;
        assert_eq!(gate.stage().await, "acceptance");

        // The stage that is only observed is not held by its requirement: the answer says so and nothing is refused.
        let (status, observed) = gate.explain_as(Some(&gate.auth), "dev_verification_to_review").await;
        assert_eq!(status, StatusCode::OK, "{observed}");
        assert_eq!(observed["enforcement"]["mode"], "observed", "{observed}");
        assert_eq!(observed["requirements_met"], false, "the Dev verification is open, and it still holds nothing: {observed}");
    }

    /// review-approval-covers-ancestors REQ-EVP-003 (EVR-D1): a merge request whose head moved from the first commit to a second one
    /// before anybody reviewed it. The person approves once, the final head, and that one approval opens the enforced transition: the
    /// earlier commit is part of what the person approved. The review goes through the REST route and the hook through the completion
    /// route, so a `review.submitted` row is never written by hand. Red on a master that asks for a statement on every commit.
    #[tokio::test]
    async fn one_approval_of_the_final_head_closes_review_approved_for_the_earlier_commit_too() {
        let process = with_problem_after_phase(CHECKED_IN).replacen(
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n",
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n    agent:\n      profile_id: openai-compatible-explore-worker\n      profile_version: 1\n      backend: kubernetes_job\n",
            1,
        );
        let gate = Gate::start(process).await;
        let first = gate.link_commit("agent/requires-gate/two-commits").await;
        let head = gate.push_commit_on(&first, "agent/requires-gate/two-commits-head").await;
        for (phase_name, task_id, task_change_id) in gate.phase_tasks.clone() {
            gate.run_phase(&phase_name, task_id, task_change_id).await;
        }
        let repo = gate.repo_id.as_uuid();
        let mr_id = Uuid::new_v4();
        sqlx::query("UPDATE product_process_execution SET current_stage_id = 'review' WHERE id = $1").bind(gate.execution_id).execute(&gate.state.db_pool).await.unwrap();
        // The head is already the second commit when the person first looks at the merge request.
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/requires-gate/two-commits-head','Two commits','alice','open')")
            .bind(mr_id).bind(repo).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(gate.phase_tasks[0].1).bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        let uri = format!("/repos/{repo}/merge-requests/{mr_id}/reviews");
        let (status, review) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state":"approved"})).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        let review_id = Uuid::parse_str(review["id"].as_str().unwrap()).unwrap();
        assert!(gate.state.spec.queue_product_process_human_review_hooks(gate.execution_id, review_id, mr_id).await.unwrap());
        let (hook_task, hook_change): (Uuid, Uuid) = sqlx::query_as(
            "SELECT task.id, task.repository_change_id FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
              WHERE phase.execution_id = $1 AND phase.stage_id = 'review' AND phase.phase = 'after'",
        ).bind(gate.execution_id).fetch_one(&gate.state.db_pool).await.unwrap();
        gate.finish_run("review-after", hook_task, hook_change).await;

        let (_, answer) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        let (status, completed) = gate.complete_rest(hook_task).await;
        assert_eq!(status, StatusCode::OK, "the one approval of the head covers the earlier commit: {completed}\nexplanation: {answer}");
        assert_eq!(gate.stage().await, "acceptance");
        // The explanation names the row of the head for both commits (EVR-D5).
        let review_req = answer["requirements"].as_array().unwrap().iter().find(|req| req["requirement"]["kind"] == "review_approved").unwrap_or_else(|| panic!("{answer}"));
        assert_eq!(review_req["closed"], true, "{answer}");
        let closed_by = review_req["closed_by"].as_array().unwrap();
        assert_eq!(closed_by.len(), 2, "one closing row for each commit of the change, in the order of `commits`: {answer}");
        assert!(closed_by.iter().all(|row| row["commit"] == head.as_str() && row["predicate_type"] == "review.submitted"), "both commits are closed by the row of the head: {answer}");
    }

    /// review-approval-covers-ancestors REQ-EVP-003 (EVR-D2, EVR-D4): the server's `CommitAncestry` over a real repository. A commit is
    /// contained in itself and in the commit built on it, not in its parent or in a sibling; a pair git cannot answer is "not an ancestor".
    #[tokio::test]
    async fn the_server_ancestry_answers_from_git_and_reads_a_git_error_as_not_an_ancestor() {
        use spec::CommitAncestry;
        let gate = Gate::start(CHECKED_IN.to_owned()).await;
        let first = gate.link_commit("agent/requires-gate/ancestry").await;
        let on_top = gate.push_commit_on(&first, "agent/requires-gate/ancestry-top").await;
        let sibling = gate.push_next_commit(&first, "agent/requires-gate/ancestry-sibling").await;
        let ancestry = crate::commit_ancestry::GitCommitAncestry::new(gate.state.git_backend.clone());
        let repo = gate.repo_id;
        assert!(ancestry.is_ancestor_or_equal(repo, &first, &first).await, "a commit contains itself");
        assert!(ancestry.is_ancestor_or_equal(repo, &first, &on_top).await, "the commit built on top contains its parent");
        assert!(!ancestry.is_ancestor_or_equal(repo, &on_top, &first).await, "the parent does not contain the commit built on it");
        assert!(!ancestry.is_ancestor_or_equal(repo, &first, &sibling).await && !ancestry.is_ancestor_or_equal(repo, &sibling, &first).await, "a sibling branch contains neither");
        let missing = "ab".repeat(20);
        assert!(!ancestry.is_ancestor_or_equal(repo, &missing, &on_top).await, "a commit that does not exist is not an ancestor");
        assert!(!ancestry.is_ancestor_or_equal(repo, &first, &missing).await, "nothing is contained in a commit that does not exist");
        assert!(!ancestry.is_ancestor_or_equal(repo, "not-a-commit", &on_top).await, "a value that is no object id is not an ancestor");
    }

    /// The process of the two-commit review tests: the review stage waits for a hook that the human review queues.
    fn with_review_hook(process: &str) -> String {
        with_problem_after_phase(process).replacen(
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n",
            "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n    agent:\n      profile_id: openai-compatible-explore-worker\n      profile_version: 1\n      backend: kubernetes_job\n",
            1,
        )
    }

    /// Moves the execution to the review stage with the phases of the earlier stages done.
    async fn enter_review(gate: &Gate) {
        for (phase_name, task_id, task_change_id) in gate.phase_tasks.clone() {
            gate.run_phase(&phase_name, task_id, task_change_id).await;
        }
        sqlx::query("UPDATE product_process_execution SET current_stage_id = 'review' WHERE id = $1").bind(gate.execution_id).execute(&gate.state.db_pool).await.unwrap();
    }

    /// A person's decision over the REST review route, then the hook the approval queues, finished and not yet completed.
    async fn review_and_finish_hook(gate: &Gate, mr_id: Uuid, state: &str) -> Uuid {
        let uri = format!("/repos/{}/merge-requests/{mr_id}/reviews", gate.repo_id.as_uuid());
        let (status, review) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state": state})).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        let review_id = Uuid::parse_str(review["id"].as_str().unwrap()).unwrap();
        assert!(gate.state.spec.queue_product_process_human_review_hooks(gate.execution_id, review_id, mr_id).await.unwrap());
        let (hook_task, hook_change): (Uuid, Uuid) = sqlx::query_as(
            "SELECT task.id, task.repository_change_id FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
              WHERE phase.execution_id = $1 AND phase.stage_id = 'review' AND phase.phase = 'after'",
        ).bind(gate.execution_id).fetch_one(&gate.state.db_pool).await.unwrap();
        gate.finish_run("review-after", hook_task, hook_change).await;
        hook_task
    }

    fn review_requirement(answer: &serde_json::Value) -> &serde_json::Value {
        answer["requirements"].as_array().unwrap().iter().find(|req| req["requirement"]["kind"] == "review_approved").unwrap_or_else(|| panic!("{answer}"))
    }

    /// review-approval-covers-ancestors REQ-EVP-003 (EVR-D1): a commit added to the merge request after the head was approved is not
    /// covered by that approval. The commit is appended to the branch of the open merge request through `update_branch`, as an agent
    /// adds work to it; the review goes over the REST route and the hook completes over the completion route.
    #[tokio::test]
    async fn a_commit_appended_after_the_approval_keeps_the_transition_waiting() {
        let gate = Gate::start(with_review_hook(CHECKED_IN)).await;
        let branch = "agent/requires-gate/appended";
        let first = gate.link_commit(branch).await;
        enter_review(&gate).await;
        let mr_id = gate.open_merge_request_of(branch, &first).await;
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(gate.phase_tasks[0].1).bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        let hook_task = review_and_finish_hook(&gate, mr_id, "approved").await;
        let (_, covered) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(review_requirement(&covered)["closed"], true, "the approved head closes the only commit: {covered}");

        let appended = gate.append_to_branch(branch, &first).await;
        let recorded: Option<String> = sqlx::query_scalar("SELECT commit_sha FROM agent_provenance WHERE repo_id = $1 AND repository_change_id = $2 AND commit_sha = $3")
            .bind(gate.repo_id.as_uuid()).bind(gate.change_id).bind(&appended).fetch_optional(&gate.state.db_pool).await.unwrap();
        assert_eq!(recorded.as_deref(), Some(appended.as_str()), "the append through update_branch records its commit under the change");

        let (_, open) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(review_requirement(&open)["closed"], false, "{open}");
        assert_eq!(review_requirement(&open)["gaps"], serde_json::json!([{"gap": "no_statement", "commit": appended}]), "only the commit after the approval is open: {open}");
        let (status, refused) = gate.complete_rest(hook_task).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert!(refused.to_string().contains(&appended) && !refused.to_string().contains(&first), "the refusal names the commit after the approval: {refused}");
        assert_eq!(gate.stage().await, "review");

        // A person who approves the new head closes both commits.
        let uri = format!("/repos/{}/merge-requests/{mr_id}/reviews", gate.repo_id.as_uuid());
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state": "approved"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, closed) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(review_requirement(&closed)["closed"], true, "{closed}");
    }

    /// review-approval-covers-ancestors REQ-EVP-003 (EVR-D1): a request for changes on the head takes the closing back from the earlier
    /// commit too: the explanation keeps both commits open on the row of the request, and the hook is refused.
    #[tokio::test]
    async fn a_request_for_changes_on_the_head_keeps_the_transition_waiting_for_the_earlier_commit_too() {
        let gate = Gate::start(with_review_hook(CHECKED_IN)).await;
        let first = gate.link_commit("agent/requires-gate/changes-base").await;
        let head = gate.push_commit_on(&first, "agent/requires-gate/changes-head").await;
        enter_review(&gate).await;
        let mr_id = gate.open_merge_request_of("agent/requires-gate/changes-head", &head).await;
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(gate.phase_tasks[0].1).bind(mr_id).execute(&gate.state.db_pool).await.unwrap();
        let hook_task = review_and_finish_hook(&gate, mr_id, "approved").await;
        let (_, covered) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(review_requirement(&covered)["closed"], true, "the one approval of the head closes both commits: {covered}");

        // The request comes after the approval and before the hook completes.
        let uri = format!("/repos/{}/merge-requests/{mr_id}/reviews", gate.repo_id.as_uuid());
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state": "changes_requested"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, reopened) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        let requirement = review_requirement(&reopened);
        assert_eq!(requirement["closed"], false, "{reopened}");
        let gaps = requirement["gaps"].as_array().unwrap();
        assert_eq!(gaps.len(), 2, "both commits are open: {reopened}");
        assert!(gaps.iter().all(|gap| gap["gap"] == "not_passed"), "{reopened}");
        assert_eq!(gaps.iter().map(|gap| gap["evidence_id"].clone()).collect::<std::collections::HashSet<_>>().len(), 1, "both name the row of the request on the head: {reopened}");
        let (status, refused) = gate.complete_rest(hook_task).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        // The hook is refused earlier than the requirements here: the latest decision of the reviewer is not an approval, so the human review
        // itself is not durable. The explanation above is where both commits are named.
        assert!(refused.to_string().contains("durable human approval"), "{refused}");
        assert_eq!(gate.stage().await, "review");
    }

    /// A request for changes after the approval takes `review_approved` away again, and the refusal says so.
    #[tokio::test]
    async fn a_request_for_changes_on_the_head_reopens_review_approved_in_the_explanation() {
        let gate = Gate::start(with_review_requires(CHECKED_IN)).await;
        let sha = gate.link_commit("agent/requires-gate/review-changes").await;
        let repo = gate.repo_id.as_uuid();
        let mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/requires-gate/review-changes','Requires kinds changes','alice','open')")
            .bind(mr_id).bind(repo).execute(&gate.state.db_pool).await.unwrap();
        let uri = format!("/repos/{repo}/merge-requests/{mr_id}/reviews");
        record_dev_verification(&gate, &sha, "succeeded", true).await;
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state":"approved"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, met) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(met["requirements_met"], true, "{met}");
        let (status, _) = post_json_as(&gate.app, Some(&gate.auth), &uri, serde_json::json!({"state":"changes_requested"})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, reopened) = gate.explain_as(Some(&gate.auth), "review_to_acceptance").await;
        assert_eq!(reopened["requirements_met"], false, "{reopened}");
        assert_eq!((reopened["requirements"][0]["closed"].as_bool(), reopened["requirements"][1]["closed"].as_bool()), (Some(true), Some(false)), "{reopened}");
        assert_eq!(reopened["requirements"][1]["gaps"][0]["gap"], "not_passed", "{reopened}");
    }

    /// The `dev_verification` stage is derived from observed state, so a `dev_verified` requirement on its transition only reports.
    #[tokio::test]
    async fn the_explanation_of_the_observed_dev_stage_says_its_requirement_is_not_applied() {
        let gate = Gate::start(with_dev_stage_requires(CHECKED_IN)).await;
        let sha = gate.link_commit("agent/requires-gate/dev-observed").await;
        record_dev_verification(&gate, &sha, "succeeded", true).await;

        let (status, answer) = gate.explain_as(Some(&gate.auth), "dev_verification_to_review").await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["requirements"][0]["closed"], true, "the Evidence is still read and reported: {answer}");
        assert_eq!(answer["enforcement"]["mode"], "observed", "{answer}");
        let note = answer["enforcement"]["note"].as_str().unwrap();
        assert!(note.contains("stage dev_verification is observed") && note.contains("not applied as a condition of advancing"), "the answer says the requirement does not gate the stage: {note}");
    }

    /// A second change of the same System in the same repository, to show that its statements stay out of the first change's answer.
    async fn another_change_of(gate: &Gate) -> (Uuid, Uuid) {
        let (system_id, spec_repo): (Uuid, Uuid) = sqlx::query_as("SELECT system_id, repo_id FROM spec_change WHERE id = (SELECT spec_change_id FROM repository_change WHERE id = $1)")
            .bind(gate.change_id).fetch_one(&gate.state.db_pool).await.unwrap();
        let (spec_change_id, change_id) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'another-gate', $4)")
            .bind(spec_change_id).bind(system_id).bind(spec_repo).bind(&gate.source_sha).execute(&gate.state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(change_id).bind(spec_change_id).bind(gate.repo_id.as_uuid()).execute(&gate.state.db_pool).await.unwrap();
        (spec_change_id, change_id)
    }

    /// An approved proposal for `spec_change_id` through the store, the way the merge of the proposal makes one.
    async fn approve_proposal(gate: &Gate, spec_change_id: Uuid, commit: &str) {
        let mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject, status) VALUES ($1, $2, 'main', $2, $3, 'Approved proposal', 'alice', 'merged')")
            .bind(mr_id).bind(gate.repo_id.as_uuid()).bind(format!("proposal-{mr_id}")).execute(&gate.state.db_pool).await.unwrap();
        gate.state.spec.ensure_execution_plan(spec_change_id, mr_id, "intent", "spec", commit).await.unwrap();
    }

    /// evidence-human-kinds REQ-EVK-003: the answer names the approval of the specification and the acceptance of this change, whichever
    /// commit they are about, and no other change's. It was red on a master whose answer carried only the Evidence of the commits of
    /// `agent_provenance`: neither commit below is one, so the statements were written and the answer did not show them.
    #[tokio::test]
    async fn the_release_explanation_names_the_human_decisions_of_its_own_change_over_rest_and_mcp() {
        let gate = Gate::start(CHECKED_IN.to_owned()).await;
        let uri = format!("/repos/{}/changes/{}/release-explanation", gate.repo_id.as_uuid(), gate.change_id);
        let arguments = serde_json::json!({ "repo_id": gate.repo_id.as_uuid(), "repository_change_id": gate.change_id });
        let (status, before) = get_json_as(&gate.app, Some(&gate.auth), &uri).await;
        assert_eq!(status, StatusCode::OK, "{before}");
        assert_eq!(before["decisions"], serde_json::json!([]), "a change nobody approved or accepted has no decisions, and the answer says so: {before}");

        let spec_change_id: Uuid = sqlx::query_scalar("SELECT spec_change_id FROM repository_change WHERE id = $1").bind(gate.change_id).fetch_one(&gate.state.db_pool).await.unwrap();
        let (approved, accepted) = ("a1".repeat(20), "b2".repeat(20));
        approve_proposal(&gate, spec_change_id, &approved).await;
        let mut conn = gate.state.db_pool.acquire().await.unwrap();
        crate::mvp_acceptance::record_human_accepted(&mut conn, gate.repo_id, gate.change_id, &accepted, "alice").await.unwrap();
        // Another change approved the very same commit and accepted the very same one.
        let (other_spec_change, other_change) = another_change_of(&gate).await;
        approve_proposal(&gate, other_spec_change, &approved).await;
        crate::mvp_acceptance::record_human_accepted(&mut conn, gate.repo_id, other_change, &accepted, "bob").await.unwrap();
        drop(conn);

        let (status, rest) = get_json_as(&gate.app, Some(&gate.auth), &uri).await;
        assert_eq!(status, StatusCode::OK, "{rest}");
        let decisions = rest["decisions"].as_array().unwrap_or_else(|| panic!("the answer carries decisions: {rest}"));
        assert_eq!(decisions.len(), 2, "one approval and one acceptance, and none of the other change: {rest}");
        let approval = decisions.iter().find(|row| row["predicate_type"] == "spec.approved").unwrap_or_else(|| panic!("{rest}"));
        assert_eq!(approval["commit"], approved.as_str());
        assert_eq!(approval["predicate"]["spec_change_id"], spec_change_id.to_string());
        let acceptance = decisions.iter().find(|row| row["predicate_type"] == "human.accepted").unwrap_or_else(|| panic!("{rest}"));
        assert_eq!(acceptance["commit"], accepted.as_str());
        assert_eq!(acceptance["predicate"]["accepted_by"], "alice");
        assert!(rest["commits"].as_array().unwrap().iter().all(|commit| commit["evidence"].as_array().unwrap().iter().all(|row| row["predicate_type"] != "spec.approved" && row["predicate_type"] != "human.accepted")),
            "the decisions are not about the commits the change wrote: {rest}");

        let mcp = output(&gate.tool("explain_change_release", arguments).await);
        assert_eq!(mcp, rest, "REST and MCP give one answer");
    }
