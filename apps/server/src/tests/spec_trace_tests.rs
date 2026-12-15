use super::*;

    /// spec-reading-view 2.3 (REQ-SVW-003, REQ-SVW-005, D3-A/D4-A): the trace read-model on a real database,
    /// with real adopted tasks, runs, Merge Requests on real branches and check runs of both outcomes.
    /// Red and green come from the check records of the head commit of the task's Merge Request.
    #[tokio::test]
    async fn the_trace_of_a_task_reads_runs_merge_requests_and_the_verdict_from_platform_records() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Trace Org", common::OrgSlug::new(format!("trace_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("trace-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();

        // Real git: main plus one branch per Merge Request, each with its own commit.
        let bare = state.storage.repo_dir(repo_id);
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().to_str().unwrap();
        for args in [&["init", "--initial-branch=main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "T"]] {
            run_git(args, dir).await;
        }
        std::fs::write(work.path().join("README.md"), "base\n").unwrap();
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "base"], dir).await;
        let mut tips = std::collections::HashMap::new();
        for branch in ["agent/red", "agent/green", "agent/recorded"] {
            run_git(&["checkout", "-q", "-b", branch, "main"], dir).await;
            std::fs::write(work.path().join("work.txt"), branch).unwrap();
            run_git(&["add", "."], dir).await;
            run_git(&["commit", "-m", branch], dir).await;
            tips.insert(branch, rev_parse(dir, "HEAD").await);
        }
        // The "recorded" branch is not pushed: its Merge Request has no live branch, only the commit the platform recorded.
        run_git(&["push", bare.to_str().unwrap(), "main", "agent/red", "agent/green"], dir).await;

        let system_id = common::OrgId::new(Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id.as_uuid()).bind(format!("trace-system-{}", system_id.as_uuid())).bind(format!("trace_sys_{}", &system_id.as_uuid().simple().to_string()[..16])).execute(&pool).await.unwrap();
        state.system_repositories.add(system_id, repo_id, metadata::SystemRepositoryRole::Spec).await.unwrap();
        let capability = spec::parse("trace-cap", "# Trace cap\n\n## Purpose\nTrace things.\n\n## Requirements\n\n### Requirement: Trace thing\n<!-- id: REQ-TRC-001 -->\nThe platform MUST trace.\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n").unwrap();
        state.spec.replace_specs(repo_id, Some(system_id.as_uuid()), spec::SpecScope::System, "spec-sha-1", &[capability]).await.unwrap();
        let slug = format!("trace-change-{}", Uuid::new_v4().simple());
        // The checklist is already pushed (the adopt tool's contract): commit `tasks.md`
        // whose bytes parse to exactly the store rows, and pin the change to that commit.
        let checklist = "## 1. Work\n- [ ] 1.1 Red task (Sonnet; REQ-TRC-001; без зависимостей; ловушка: x)\n- [ ] 1.2 Green task (Opus; REQ-TRC-001; без зависимостей)\n- [ ] 1.3 Task without any Merge Request (Sonnet)\n- [ ] 1.4 Task whose branch is gone (Sonnet)\n";
        std::fs::create_dir_all(work.path().join("openspec/changes").join(&slug)).unwrap();
        std::fs::write(work.path().join("openspec/changes").join(&slug).join("tasks.md"), checklist).unwrap();
        run_git(&["checkout", "-q", "main"], dir).await;
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the pushed checklist"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let pinned_sha = rev_parse(dir, "HEAD").await;
        let tasks = spec::parse_tasks("## 1. Work\n- [ ] 1.1 Red task (Sonnet; REQ-TRC-001; без зависимостей; ловушка: x)\n- [ ] 1.2 Green task (Opus; REQ-TRC-001; без зависимостей)\n- [ ] 1.3 Task without any Merge Request (Sonnet)\n- [ ] 1.4 Task whose branch is gone (Sonnet)\n").unwrap();
        let delta = spec::ChangeDelta { capability_key: "trace-cap".into(), requirement_key: "REQ-TRC-001".into(), operation: spec::ChangeOperation::Added, name: "Trace thing".into(), text: "The platform MUST trace.".into() };
        let change = spec::ParsedChangeInput { slug: slug.clone(), title: Some("Trace change".into()), proposal: Some("p".into()), created_from_sha: pinned_sha.clone(), archived_at: None, change_class: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![delta], tasks };
        // REQ-SDEL-003: an archived implementation correction -- the trace must still name the stable
        // requirement it corrects, the commit its artifacts came from and the evidence it owes.
        let correction_slug = format!("trace-correction-{}", Uuid::new_v4().simple());
        let correction_change = spec::ParsedChangeInput {
            slug: correction_slug.clone(),
            title: Some("Trace correction".into()),
            proposal: Some("p".into()),
            created_from_sha: "correction-sha-1".into(),
            archived_at: Some(chrono::Utc::now()),
            change_class: Some("implementation_correction".into()),
            repository_ids: vec![repo_id.as_uuid()],
            deltas: vec![],
            tasks: vec![],
        };
        let corrections = std::collections::HashMap::from([(
            correction_slug.clone(),
            serde_json::json!({
                "requirements": [{"id": "REQ-TRC-001", "relation": "corrects"}],
                "observed": "трассировка теряется",
                "expected": "трассировка сохраняется",
                "reproduction": "заархивировать change и прочитать trace",
                "scope": "apps/server spec_trace",
                "verification": "этот тест",
            }),
        )]);
        state.spec.replace_changes_with_corrections(repo_id, system_id.as_uuid(), &[change, correction_change], &corrections).await.unwrap();

        let agent_subject = format!("trace-agent-{}", Uuid::new_v4().simple());
        let person = format!("trace-person-{}", Uuid::new_v4().simple());
        for subject in [&agent_subject, &person] {
            bind_and_invalidate(&state, org_id, subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
            bind_and_invalidate(&state, system_id, subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        }
        let stranger = format!("trace-stranger-{}", Uuid::new_v4().simple());
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &agent_subject, "trace agent", None).await.unwrap().token);
        let (person_auth, stranger_auth) = (authenticated_as(&pool, &person).await, authenticated_as(&pool, &stranger).await);
        let (checks, merge_requests, agent_tasks) = (state.check_runs.clone(), state.merge_requests.clone(), state.agent_tasks.clone());
        let app = build_app(state);
        let session = mcp_initialize(&app).await;
        let mcp = |tool: &'static str, args: serde_json::Value| {
            let (app, session, agent) = (app.clone(), session.clone(), agent.clone());
            async move {
                let reply = mcp_call_tool(&app, &session, Some(&agent), tool, args).await;
                // A refused call has no structured content: hand back the whole reply so the assertion shows why.
                if reply["result"]["structuredContent"].is_null() { reply } else { reply["result"]["structuredContent"].clone() }
            }
        };
        let adopted = mcp("adopt_spec_change", serde_json::json!({"system_id": system_id.as_uuid(), "slug": slug, "repo_id": repo_id.as_uuid()})).await;
        let repository_change_id = adopted["repository_change_id"].as_str().unwrap_or_else(|| panic!("adoption failed: {adopted}")).parse::<Uuid>().unwrap();
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2").bind(system_id.as_uuid()).bind(&slug).fetch_one(&pool).await.unwrap();
        // Adoption holds a change until a person releases it (REQ-SDEL-004). This test is about the
        // trace of tasks that are already being worked on, so it takes that step the way an owner does.
        agent_tasks.release_execution_for_change(repository_change_id, repo_id, "trace-owner", "the trace test works on released tasks").await.unwrap();

        // One adopted task per number, a run with its own model, and (for three of them) a Merge Request.
        let mut task_ids = std::collections::HashMap::new();
        for (number, model) in [("1.1", "model-red"), ("1.2", "model-green"), ("1.4", "model-recorded")] {
            let task: Uuid = sqlx::query_scalar("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = $2 AND s.spec_change_id = $3").bind(repo_id.as_uuid()).bind(number).bind(spec_change_id).fetch_one(&pool).await.unwrap();
            task_ids.insert(number, task);
            let claimed = mcp("claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task})).await;
            assert_eq!(claimed["status"], "in_progress", "{claimed}");
            let run = mcp("create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "trace-test", "model_id": model, "repository_change_id": repository_change_id, "agent_task_id": task})).await;
            assert!(run["id"].is_string() && run["model_id"] == model, "{run}");
        }
        let open_mr = |number: &'static str, branch: &'static str, commit: String| {
            let (pool, merge_requests, task) = (pool.clone(), merge_requests.clone(), task_ids[number]);
            async move {
                let mr_id = Uuid::new_v4();
                merge_requests.create(mr_id, repo_id, "main", repo_id, branch, &format!("MR of {number}"), "", "trace-agent", false, None).await.unwrap();
                sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'trace-agent', 'agent', 'propose_file_change', $2, $3, $4, $5)")
                    .bind(repo_id.as_uuid()).bind(branch).bind(repository_change_id).bind(task).bind(&commit).execute(&pool).await.unwrap();
                sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'trace-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
                    .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(task).bind(mr_id).execute(&pool).await.unwrap();
                mr_id
            }
        };
        open_mr("1.1", "agent/red", tips["agent/red"].clone()).await;
        open_mr("1.2", "agent/green", tips["agent/green"].clone()).await;
        open_mr("1.4", "agent/recorded", tips["agent/recorded"].clone()).await;
        let report = |branch: &'static str, context: &'static str, status: metadata::CheckStatus, conclusion: Option<metadata::CheckConclusion>| {
            let (checks, sha) = (checks.clone(), common::Oid::new(tips[branch].clone()).unwrap());
            async move { checks.upsert_check_run(repo_id, &sha, context, status, conclusion, serde_json::json!({}), None, &[]).await.unwrap(); }
        };
        use metadata::{CheckConclusion::*, CheckStatus::*};
        report("agent/red", "ci/build", Completed, Some(Success)).await;
        report("agent/red", "ci/test", Completed, Some(Failure)).await;
        report("agent/green", "ci/build", Completed, Some(Success)).await;
        report("agent/green", "ci/test", Completed, Some(Success)).await;
        report("agent/recorded", "ci/build", Completed, Some(Success)).await;
        // Noise that must not decide anything: a green check on the BASE commit, and the text of the run's own summary.
        let base = rev_parse(dir, "main").await;
        checks.upsert_check_run(repo_id, &common::Oid::new(base).unwrap(), "ci/test", Completed, Some(Failure), serde_json::json!({}), None, &[]).await.unwrap();

        let uri = |query: &str| format!("/systems/{}/spec/trace?{query}", system_id.as_uuid());
        let trace = |number: &'static str| {
            let (app, auth, uri) = (app.clone(), person_auth.clone(), uri(&format!("change={slug}&task={number}")));
            async move {
                let (status, body) = get_json_as(&app, Some(&auth), &uri).await;
                assert_eq!(status, StatusCode::OK, "{body}");
                body
            }
        };

        // Red: one of the two checks of the head commit failed. The run's own model is the one that ran.
        let red = trace("1.1").await;
        assert_eq!(red["verdict"], "red", "{red}");
        let repository = &red["repositories"][0];
        assert_eq!(repository["accepted_task"]["id"], task_ids["1.1"].to_string());
        assert_eq!(repository["runs"][0]["model_id"], "model-red", "the model that ran comes from the run record: {red}");
        assert_eq!(red["task"]["model"], "Sonnet", "the model the line declares stays a separate, declared field");
        let mr = &repository["merge_requests"][0];
        assert_eq!((mr["head_sha"].as_str(), mr["head_sha_source"].as_str()), (Some(tips["agent/red"].as_str()), Some("branch_tip")), "{mr}");
        assert_eq!(mr["checks"].as_array().unwrap().len(), 2, "only the checks of the head commit, not the failed one on the base: {mr}");
        assert_eq!(red["source"]["path"], format!("openspec/changes/{slug}/tasks.md"));
        assert_eq!(red["source"]["commit"], *pinned_sha, "the trace cites the pinned committed checklist, not a mutable sha");

        // Green: every check of the head commit succeeded.
        let green = trace("1.2").await;
        assert_eq!(green["verdict"], "green", "{green}");
        assert_eq!(green["repositories"][0]["runs"][0]["model_id"], "model-green");

        // Adopted, but no Merge Request and no check: neither red nor green.
        let none = trace("1.3").await;
        assert_eq!(none["verdict"], "none", "{none}");
        assert_eq!(none["repositories"][0]["merge_requests"], serde_json::json!([]));
        assert_eq!(none["repositories"][0]["runs"], serde_json::json!([]));

        // The branch is gone: the commit the platform recorded is the head, and says so.
        let recorded = trace("1.4").await;
        assert_eq!(recorded["verdict"], "green", "{recorded}");
        assert_eq!(recorded["repositories"][0]["merge_requests"][0]["head_sha_source"], "recorded");

        // A check that has not finished keeps a green task from being green; it does not make it red.
        report("agent/green", "ci/deploy", InProgress, None).await;
        assert_eq!(trace("1.2").await["verdict"], "none");

        // The requirement view: where it is written, which change and tasks touch it.
        let (status, requirement) = get_json_as(&app, Some(&person_auth), &uri("requirement=REQ-TRC-001")).await;
        assert_eq!(status, StatusCode::OK, "{requirement}");
        assert_eq!(requirement["requirement"]["capability_key"], "trace-cap");
        assert_eq!(requirement["source"]["path"], "openspec/specs/trace-cap/spec.md");
        assert_eq!(requirement["source"]["commit"], "spec-sha-1");
        assert_eq!(requirement["changes"][0]["slug"], slug.as_str());
        assert_eq!(requirement["changes"][0]["operations"], serde_json::json!(["ADDED"]));
        let numbers: Vec<&str> = requirement["changes"][0]["tasks"].as_array().unwrap().iter().filter_map(|t| t["number"].as_str()).collect();
        assert_eq!(numbers, ["1.1", "1.2"], "only the tasks whose line names the requirement");

        // The MCP trace and this read-model read the same tasks.
        let mcp_trace = mcp("get_change_trace", serde_json::json!({"system_id": system_id.as_uuid(), "slug": slug})).await;
        let mcp_task_ids: Vec<&str> = mcp_trace["repositories"][0]["tasks"].as_array().unwrap().iter().filter_map(|t| t["id"].as_str()).collect();
        assert!(mcp_task_ids.contains(&task_ids["1.1"].to_string().as_str()), "{mcp_trace}");
        assert_eq!(mcp_trace["source_sha"], *pinned_sha, "the trace names the commit the change's artifacts came from: {mcp_trace}");
        assert!(mcp_trace.get("correction").is_none(), "a change that declares no correction carries none: {mcp_trace}");

        // REQ-SDEL-003: after archival the correction still answers with its stable requirement
        // reference, the commit its artifacts came from and the evidence it owes.
        let archived_trace = mcp("get_change_trace", serde_json::json!({"system_id": system_id.as_uuid(), "slug": correction_slug})).await;
        assert_eq!(archived_trace["correction"]["requirements"][0]["id"], "REQ-TRC-001", "{archived_trace}");
        assert_eq!(archived_trace["correction"]["requirements"][0]["relation"], "corrects", "{archived_trace}");
        assert_eq!(archived_trace["correction"]["verification"], "этот тест", "{archived_trace}");
        assert_eq!(archived_trace["source_sha"], "correction-sha-1", "{archived_trace}");

        // Design D6: one answer holds the verdict of every task line, from the same function as the per-task answers.
        // The branch of 1.2 got an unfinished check just above, so its verdict is `none` here too.
        let (status, batch) = get_json_as(&app, Some(&person_auth), &uri(&format!("change={slug}"))).await;
        assert_eq!(status, StatusCode::OK, "{batch}");
        assert_eq!(batch["kind"], "change");
        assert_eq!(batch["change"]["slug"], slug.as_str());
        let verdicts: Vec<(&str, &str)> = batch["tasks"].as_array().unwrap().iter().map(|t| (t["number"].as_str().unwrap(), t["verdict"].as_str().unwrap())).collect();
        let expected: [(&'static str, &'static str); 4] = [("1.1", "red"), ("1.2", "none"), ("1.3", "none"), ("1.4", "green")];
        assert_eq!(verdicts, expected, "file order, one verdict per line: {batch}");
        for (number, verdict) in expected {
            assert_eq!(trace(number).await["verdict"], verdict, "the batch and the per-task answer must agree for {number}");
        }
        let (status, _) = get_json_as(&app, Some(&stranger_auth), &uri(&format!("change={slug}"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the batch answer is as private as the per-task one");
        let (status, _) = get_json_as(&app, Some(&person_auth), &uri("change=no-such-change")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Refusals: a stranger to the System, an unknown task, a malformed question.
        let (status, _) = get_json_as(&app, Some(&stranger_auth), &uri(&format!("change={slug}&task=1.1"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a person without a grant on the System reads no trace");
        let (status, _) = get_json_as(&app, Some(&person_auth), &uri(&format!("change={slug}&task=9.9"))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = get_json_as(&app, Some(&person_auth), &uri("task=1.1")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a task number without its change is no question");
        let (status, _) = get_json_as(&app, None, &uri("requirement=REQ-TRC-001")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
