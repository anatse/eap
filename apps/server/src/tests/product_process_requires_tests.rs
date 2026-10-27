//! `evidence-gated-transitions` 1.1 (REQ-EGT-002): a transition that `requires` a passed check does not run on an agent's
//! own report. The scenario is the real Git Discovery flow: published definition, imported change, REST start, real phase
//! tasks and Agent Runs over the MCP route. The only Evidence the change has is what the Run lifecycle itself writes.
use super::*;

    #[tokio::test]
    #[ignore = "red until evidence-gated-transitions 2.1 applies `requires` at the advance sites; run with --ignored"]
    async fn an_agent_report_does_not_advance_a_stage_whose_transition_requires_a_passed_check() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(
            org_id, None, "Requires Gate",
            common::OrgSlug::new(format!("requires_gate_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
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
        let provider = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Provider, "requires-gate-provider", &serde_json::json!({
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
        let profile_id = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Profile, "openai-compatible-explore-worker", &serde_json::json!({
            "ready": true, "capabilities": ["explore"], "isolation": "standard",
            "image": image, "service_account": "agent",
            "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600,
        }), "alice").await.unwrap();
        state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Assignment, "requires-gate-assignment", &serde_json::json!({
            "profile_id": profile_id.slug, "profile_version": 1,
            "scope": {"kind": "organization", "id": org_id.as_uuid()}, "effect": "allow", "enabled": true,
        }), "alice").await.unwrap();
        state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Runtime, "requires-gate-runtime", &serde_json::json!({
            "profile_id": profile_id.slug, "profile_version": 1, "role": "explore", "deployment": deployment.slug,
            "priority": 1, "max_concurrency": 1, "enabled": true,
        }), "alice").await.unwrap();
        state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Skillset, "requires-gate-notes", &serde_json::json!({
            "display_name": "Requires gate instructions", "notes": "REQUIRES-GATE-NOTE", "tools": ["mcp__semantic_search_specifications"],
        }), "alice").await.unwrap();

        // The checked-in lifecycle with two edits: the first stage gets an `after` phase, so its stage advances only
        // when a later Run completes (after the agent's own report exists), and its outgoing transition requires a check.
        let checked_in = include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml");
        let process = checked_in
            .replacen(
                "    adapter: discussion_intent\n    role: reader\n",
                "    adapter: discussion_intent\n    role: reader\n    after_skills:\n      - skillset: requires-gate-notes\n        version: 1\n",
                1,
            )
            .replacen(
                "  - id: problem_to_hypothesis\n    from: problem\n    to: hypothesis\n    kind: forward\n    condition: always\n",
                "  - id: problem_to_hypothesis\n    from: problem\n    to: hypothesis\n    kind: forward\n    condition: always\n    requires:\n      - kind: check_passed\n        context: ci/unit\n",
                1,
            );
        assert_ne!(process, checked_in, "the variant must change the checked-in process");
        assert!(process.contains("context: ci/unit") && process.contains("after_skills:"), "both edits must apply to the real document");

        let work = tempfile::tempdir().unwrap();
        let work_path = work.path().to_string_lossy().to_string();
        run_git(&["init", "--initial-branch=main"], &work_path).await;
        run_git(&["config", "user.email", "requires-gate@example.test"], &work_path).await;
        run_git(&["config", "user.name", "Requires Gate Test"], &work_path).await;
        let files = [
            ("openspec/processes/ai-product-lifecycle.yaml", process.clone()),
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
        assert_eq!(started["definition"]["transitions"][0]["requires"][0]["context"], "ci/unit", "the pinned definition carries the requirement");

        let phase_tasks: Vec<(String, Uuid, Uuid)> = sqlx::query_as(
            "SELECT phase.phase, phase.agent_task_id, task.repository_change_id
               FROM product_process_phase_invocation phase JOIN agent_task task ON task.id = phase.agent_task_id
              WHERE phase.execution_id = $1 ORDER BY phase.phase_order",
        ).bind(execution_id).fetch_all(&state.db_pool).await.unwrap();
        assert_eq!(phase_tasks.iter().map(|(phase, _, _)| phase.as_str()).collect::<Vec<_>>(), ["main", "after"]);

        let agent_pat = auth::pat::create_agent(&state.db_pool, "alice", "requires gate phase test", None).await.unwrap();
        let agent_bearer = format!("Bearer {}", agent_pat.token);
        let mcp_session = mcp_initialize(&app).await;
        let current_stage = |state: AppState| async move {
            state.spec.list_product_process_executions(repo_id, change_id).await.unwrap()
                .into_iter().find(|item| item.id == execution_id).unwrap().current_stage_id
        };
        let mut last_completion = serde_json::Value::Null;
        for (phase_name, task_id, task_change_id) in &phase_tasks {
            let claimed = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "claim_task", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "task_id": task_id,
            })).await;
            assert!(claimed["result"]["structuredContent"]["id"].is_string(), "{phase_name} task claim: {claimed}");
            let created = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "create_agent_run", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "harness": format!("requires-gate-{phase_name}"),
                "agent_task_id": task_id, "repository_change_id": task_change_id,
            })).await;
            let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create {phase_name} Run: {created}"))).unwrap();
            let running = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "running", "summary": format!("{phase_name} started"),
            })).await;
            assert_eq!(running["result"]["structuredContent"]["status"], "running", "{running}");
            if phase_name == "main" {
                let published = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "publish_explore_result", serde_json::json!({
                    "repo_id": repo_id.as_uuid(), "agent_run_id": run_id,
                    "answer": "The imported proposal contains the investigated problem statement.", "grounded": true,
                    "sources": [{"tool":"mcp__semantic_search_files", "kind":"file", "reference":"openspec/changes/requires-gate/proposal.md", "revision":source_sha}],
                    "tool_calls": [{"round":1, "name":"mcp__semantic_search_files", "arguments":{"query":"problem statement"}, "ok":true, "sources":1}],
                })).await;
                assert!(published["result"]["structuredContent"].is_object(), "main phase publishes a real typed result: {published}");
            }
            let finished = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "completed",
                "summary": format!("{phase_name} finished"), "outcome": "success",
            })).await;
            assert_eq!(finished["result"]["structuredContent"]["status"], "completed", "{finished}");
            last_completion = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "complete_task", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "task_id": task_id,
            })).await;
            if phase_name == "main" {
                assert!(last_completion["result"]["structuredContent"]["id"].is_string(), "{last_completion}");
                assert_eq!(current_stage(state.clone()).await, "problem", "the after phase is still pending");
            }
        }

        // Precondition, read from the API and not assumed: the change has Evidence, it is the agent's own report, and
        // nothing in it satisfies a check. A row inserted by hand would make this test prove nothing about the producers.
        let (evidence_status, evidence) = get_json_as(&app, Some(&auth), &format!("/repos/{}/evidence?limit=200", repo_id.as_uuid())).await;
        assert_eq!(evidence_status, StatusCode::OK, "{evidence}");
        let rows = evidence["evidence"].as_array().expect("evidence list");
        assert!(rows.iter().any(|row| row["predicate_type"] == "agent.reported"), "the Run lifecycle wrote an agent report: {evidence}");
        assert!(rows.iter().all(|row| row["satisfies"].as_array().is_some_and(Vec::is_empty)),
            "no row of this change satisfies a check or a validation: {evidence}");

        assert_eq!(current_stage(state.clone()).await, "problem",
            "an agent report must not run a transition that requires a passed check ci/unit; completion answered: {last_completion}");
        assert!(last_completion.to_string().contains("ci/unit"),
            "the answer names the unmet requirement: {last_completion}");
    }
