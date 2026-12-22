use super::*;

    /// Regression: the MCP `adopt_spec_change` read `source_repo_id` from
    /// `spec_change`, a column that table does not have (it is `repo_id`), so the
    /// tool failed for every change. No test went through the MCP surface, which
    /// is why it shipped. This one adopts a real change over MCP.
    #[tokio::test]
    async fn adopt_spec_change_over_mcp_turns_the_checklist_into_claimable_tasks() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Adopt Org", common::OrgSlug::new(format!("adopt_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        // The tool requires the checklist to be already pushed: commit `tasks.md`
        // whose bytes parse to exactly the store rows, and pin the store to that commit.
        let checklist_tree = state.git_backend.write_tree_with_files(
            repo_id,
            common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
            &[git::FileOp::Write {
                path: "openspec/changes/adopt-over-mcp/tasks.md".to_owned(),
                mode: git::FileMode::Regular,
                content: b"- [ ] 2.1 Do the thing\n".to_vec(),
            }],
        ).await.unwrap();
        let pinned_sha = state.git_backend.create_commit(
            repo_id, checklist_tree, &[],
            git::Signature { name: "adopter".to_owned(), email: "adopter@example.invalid".to_owned() },
            "the pushed checklist",
        ).await.unwrap().to_string();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("adopt-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id)
            .bind(format!("adopt-system-{system_id}"))
            .bind(format!("adopt_sys_{}", &system_id.simple().to_string()[..16]))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind("a".repeat(40)).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'adopt-over-mcp', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&pinned_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Worker', '2.1', 'Do the thing', false, 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        bind_and_invalidate(&state, org_id, "adopter", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), "adopter", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, "adopter", "adopting agent", None).await.unwrap().token);
        let app = build_app(state);

        let session = mcp_initialize(&app).await;
        let adopted = mcp_call_tool(&app, &session, Some(&agent), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "adopt-over-mcp", "repo_id": repo_id.as_uuid()})).await;
        let out = &adopted["result"]["structuredContent"];
        assert!(out.is_object(), "adopting over MCP failed: {adopted}");
        let tasks = out["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 1, "{adopted}");
        assert_eq!(out["repository_change_status"], "IN_PROGRESS", "{adopted}");
        // The adopted task is really in the repository's queue, linked to its checklist line.
        let (linked,): (i64,) = sqlx::query_as("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND spec_change_task_id IS NOT NULL").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(linked, 1);
    }

    /// plw 4.47 acceptance: an MCP session ends after `mcp_session_keep_alive` without a session event, and a tool call
    /// in flight sends none. The setting therefore bounds how long one call may run: rmcp's own 300 seconds cut every
    /// validation Job that compiled for longer and dropped the Job with the call.
    #[tokio::test]
    async fn the_session_idle_timeout_bounds_how_long_a_tool_call_may_run() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        state.validation_job_runner = Some(Arc::new(|_sha: String, _image: String, _commands: Vec<agentgw::ValidationCommand>| {
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                Ok(agentgw::ValidateProposedChangeOutput {
                    execution_id: None,
                    succeeded: true, outcome: "completed".into(), logs: "slow job done\n".into(), sandbox_profile: "isolated".into(),
                    implementation_sha: None, check_context: None, evidence_url: None, task_id: None, reused_identities: Vec::new(), source_execution_ids: Vec::new(),
                })
            })
        }));
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Slow Call Org", common::OrgSlug::new(format!("slow_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("slow-call-{}", Uuid::new_v4().simple())).await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let subject = format!("slow-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&state.db_pool, &subject, "slow agent", None).await.unwrap().token);
        let args = serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "main", "image": "any-image", "command": ["true"]});

        // The session would be gone after one second, the Job takes three: the call is cut and has no result.
        state.mcp_session_keep_alive = std::time::Duration::from_secs(1);
        let cut_app = build_app(state.clone());
        let session = mcp_initialize(&cut_app).await;
        let (cut_app_for_call, session_for_call, agent_for_call, args_for_call) = (cut_app.clone(), session.clone(), agent.clone(), args.clone());
        let cut = tokio::time::timeout(std::time::Duration::from_secs(20), tokio::spawn(async move {
            mcp_call_tool(&cut_app_for_call, &session_for_call, Some(&agent_for_call), "validate_proposed_change", args_for_call).await
        })).await;
        let completed = matches!(&cut, Ok(Ok(result)) if result["result"]["structuredContent"]["succeeded"] == true);
        assert!(!completed, "a call longer than the idle timeout must not complete: {cut:?}");

        // The same call under a timeout that covers it completes with the Job's answer.
        // (A cut call leaves its execution active until the lease lapses, which counts against the principal's quota: another principal.)
        let second_subject = format!("slow-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &second_subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let second_agent = format!("Bearer {}", auth::pat::create_agent(&state.db_pool, &second_subject, "slow agent", None).await.unwrap().token);
        state.mcp_session_keep_alive = std::time::Duration::from_secs(30);
        let app = build_app(state);
        let session = mcp_initialize(&app).await;
        let done = mcp_call_tool(&app, &session, Some(&second_agent), "validate_proposed_change", args).await;
        assert_eq!(done["result"]["structuredContent"]["succeeded"], true, "{done}");
        assert!(done["result"]["structuredContent"]["logs"].as_str().unwrap_or_default().contains("slow job done"), "{done}");
    }

    /// durable-validation-runtime REQ-VAL-001/002: `start_validation` returns the execution at once, however long the Job will take, and
    /// the same call repeated in the same MCP session finds the same execution instead of starting a second Job.
    #[tokio::test]
    async fn start_validation_returns_the_execution_at_once_and_a_repeat_finds_the_same_one() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Start Org", common::OrgSlug::new(format!("start_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("start-{}", Uuid::new_v4().simple())).await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let subject = format!("start-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&state.db_pool, &subject, "start agent", None).await.unwrap().token);
        let args = serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "main", "image": "any-image", "command": ["true"]});
        let pool = state.db_pool.clone();
        let app = build_app(state);
        let session = mcp_initialize(&app).await;

        let started_at = std::time::Instant::now();
        let first = mcp_call_tool(&app, &session, Some(&agent), "start_validation", args.clone()).await;
        let out = &first["result"]["structuredContent"];
        assert!(out["execution_id"].is_string(), "start_validation gave no execution id: {first}");
        assert!(started_at.elapsed() < std::time::Duration::from_secs(5), "start_validation waited for the Job");
        assert_eq!(out["created"], true, "{first}");

        let again = mcp_call_tool(&app, &session, Some(&agent), "start_validation", args).await;
        assert_eq!(again["result"]["structuredContent"]["execution_id"], out["execution_id"], "a repeat started a second execution: {again}");
        assert_eq!(again["result"]["structuredContent"]["created"], false, "{again}");
        let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM validation_execution WHERE repo_id = $1").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 1);

        // The execution is readable by id while it is not finished.
        let read = mcp_call_tool(&app, &session, Some(&agent), "get_validation_execution", serde_json::json!({"repo_id": repo_id.as_uuid(), "execution_id": out["execution_id"]})).await;
        assert_eq!(read["result"]["structuredContent"]["execution_id"], out["execution_id"], "{read}");
    }

    /// durable-validation-runtime REQ-VAL-002: a person (REST, as the web page reads it) sees the executions of a repository and the
    /// stored log of one, with the credential masked; an execution is not readable through another repository.
    #[tokio::test]
    async fn validation_executions_are_readable_over_rest_with_a_masked_log_and_only_through_their_own_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Rest Org", common::OrgSlug::new(format!("rest_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("rest-{}", Uuid::new_v4().simple())).await;
        let other_repo_id = create_repo_in_org(&state, org_id, &format!("rest-other-{}", Uuid::new_v4().simple())).await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let subject = format!("rest-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let token = auth::pat::create_agent(&state.db_pool, &subject, "rest agent", None).await.unwrap().token;
        let agent = format!("Bearer {token}");
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let pool = state.db_pool.clone();
        let app = build_app(state);
        let session = mcp_initialize(&app).await;
        let started = mcp_call_tool(&app, &session, Some(&agent), "start_validation", serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "main", "image": "any-image", "command": ["true"]})).await;
        let execution_id = started["result"]["structuredContent"]["execution_id"].as_str().unwrap_or_else(|| panic!("no execution id: {started}")).to_owned();
        let secret = format!("pat_0f0f0f0f-0000-0000-0000-000000000000_{}", "0123456789abcdef".repeat(2));
        sqlx::query("UPDATE validation_execution SET diagnostics = $2 WHERE id = $1")
            .bind(Uuid::parse_str(&execution_id).unwrap())
            .bind(format!("fetch https://git:{secret}@host/repo.git\nTASK_RESULT id=a type=test status=success ts=1\n"))
            .execute(&pool)
            .await
            .unwrap();

        let (status, list) = get_json_as(&app, Some(&basic), &format!("/repos/{repo_id}/validation-executions")).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let rows = list.as_array().unwrap_or_else(|| panic!("expected an array: {list}"));
        assert_eq!(rows.len(), 1, "{list}");
        assert_eq!(rows[0]["execution_id"], serde_json::json!(execution_id));
        assert!(rows[0].get("logs").is_none(), "the list must not carry logs: {list}");

        let (status, one) = get_json_as(&app, Some(&basic), &format!("/repos/{repo_id}/validation-executions/{execution_id}")).await;
        assert_eq!(status, StatusCode::OK, "{one}");
        let logs = one["logs"].as_str().unwrap_or_else(|| panic!("no logs: {one}"));
        assert!(logs.contains("TASK_RESULT id=a") && !logs.contains(&secret) && !logs.contains("git:"), "the credential stayed readable: {logs}");

        let (status, _) = get_json_as(&app, Some(&basic), &format!("/repos/{other_repo_id}/validation-executions/{execution_id}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "an execution was readable through another repository");
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/validation-executions")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// durable-validation-runtime option B: the automatic start is a per-repository switch. Reading needs read access, changing it
    /// needs administration of the repository, and it cannot be turned on without an image.
    #[tokio::test]
    async fn the_validation_autostart_setting_is_off_by_default_changed_only_by_an_administrator_and_needs_an_image() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        state.validation_image_allowlist = vec!["registry/rust:1".to_owned()];
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Auto Org", common::OrgSlug::new(format!("auto_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("auto-{}", Uuid::new_v4().simple())).await;
        let basic_for = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let mut tokens = Vec::new();
        for (name, role) in [("owner", metadata::Role::Owner), ("developer", metadata::Role::Developer), ("reader", metadata::Role::Reader)] {
            let subject = format!("auto-{name}-{}", Uuid::new_v4().simple());
            bind_and_invalidate(&state, org_id, &subject, role, metadata::Effect::Allow).await;
            tokens.push(basic_for(&auth::pat::create_agent(&state.db_pool, &subject, name, None).await.unwrap().token));
        }
        let (owner, developer, reader) = (tokens[0].clone(), tokens[1].clone(), tokens[2].clone());
        let app = build_app(state);
        let uri = format!("/repos/{repo_id}/validation-autostart");

        let (status, body) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((body["enabled"].as_bool(), body["image"].is_null()), (Some(false), true), "off by default: {body}");

        let (status, _) = put_json_as(&app, Some(&developer), &uri, serde_json::json!({"enabled": true, "image": "registry/rust:1"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a developer changed the setting");
        let (status, _) = put_json_as(&app, None, &uri, serde_json::json!({"enabled": false})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = put_json_as(&app, Some(&owner), &uri, serde_json::json!({"enabled": true})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "enabled without an image was accepted: {body}");
        let (status, body) = put_json_as(&app, Some(&owner), &uri, serde_json::json!({"enabled": true, "image": "two words"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a bad image was accepted: {body}");

        let (status, body) = put_json_as(&app, Some(&owner), &uri, serde_json::json!({"enabled": true, "image": "registry/other:1"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an image outside the allowlist was accepted: {body}");
        let (status, body) = put_json_as(&app, Some(&owner), &uri, serde_json::json!({"enabled": true, "image": " registry/rust:1 "})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((body["enabled"].as_bool(), body["image"].as_str()), (Some(true), Some("registry/rust:1")), "{body}");
        let (status, body) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!((status, body["enabled"].as_bool()), (StatusCode::OK, Some(true)), "{body}");

        let (status, _) = delete_as(&app, Some(&developer), &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = delete_as(&app, Some(&owner), &uri).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, body) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(body["enabled"].as_bool(), Some(false), "cleared setting must be off: {body}");
    }

    /// A branch with one commit of its own and an open merge request, in a repository whose `main` is seeded. Returns the state, the repository,
    /// the author's subject and the bearer the author calls MCP with.
    async fn autostart_fixture(files: serde_json::Value) -> (AppState, RepoId, String, String, String) {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        std::mem::forget(repo_root);
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Autorun Org", common::OrgSlug::new(format!("autorun_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("autorun-{}", Uuid::new_v4().simple())).await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let subject = format!("autorun-author-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let token = auth::pat::create_agent(&state.db_pool, &subject, "autorun author", None).await.unwrap().token;
        let agent = format!("Bearer {token}");
        let app = build_app(state.clone());
        let session = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(&app, &session, Some(&agent), "propose_file_change", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "new_branch": "auto-branch", "files": files, "message": "auto", "author_name": "A", "author_email": "a@example.com",
        })).await;
        assert_eq!(proposed["result"]["structuredContent"]["branch"], serde_json::json!("auto-branch"), "{proposed}");
        // A draft: agent merge requests are drafts almost all their life, and the trigger must count them.
        let opened = mcp_call_tool(&app, &session, Some(&agent), "open_merge_request", serde_json::json!({"repo_id": repo_id.as_uuid(), "source_branch": "auto-branch", "target_branch": "main", "title": "auto", "is_draft": true})).await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{opened}")).to_owned();
        (state, repo_id, subject, agent, mr_id)
    }

    fn push_event(repo_id: RepoId, reference: &str, new: &str) -> Vec<u8> {
        serde_json::to_vec(&crate::events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: reference.to_owned(), old: "0".repeat(40), new: new.to_owned() }).unwrap()
    }

    #[derive(Default)]
    struct RecordingStarter {
        calls: std::sync::Mutex<Vec<(String, String, String, String)>>,
    }

    #[async_trait::async_trait]
    impl crate::validation_autostart_trigger::AutomaticStarter for RecordingStarter {
        async fn start(&self, _repo_id: RepoId, sha: &str, image: &str, subject: &str, idempotency_key: &str) -> Result<agentgw::AutomaticValidationStart, crate::validation_autostart_trigger::StartFailure> {
            self.calls.lock().unwrap().push((sha.to_owned(), image.to_owned(), subject.to_owned(), idempotency_key.to_owned()));
            Ok(agentgw::AutomaticValidationStart { execution_id: Uuid::new_v4(), created: true })
        }
    }

    /// durable-validation-runtime option B: a push starts a validation only when the repository turned it on, only for a branch with an
    /// open merge request (a draft counts), and for a branch tip, not for a tag or a deleted branch. The run is started for the author of
    /// the merge request with the image of the setting.
    #[tokio::test]
    async fn a_push_starts_a_validation_only_when_the_repository_turned_it_on_and_the_branch_has_an_open_merge_request() {
        let (state, repo_id, author, _agent, mr_id) = autostart_fixture(serde_json::json!([{"path": "a.txt", "content": "x\n"}])).await;
        let tip = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "auto-branch").await.unwrap().to_string();
        let starter = RecordingStarter::default();
        let handle = |reference: &'static str, new: String| {
            let state = state.clone();
            let starter = &starter;
            async move { crate::validation_autostart_trigger::handle(&state, starter, crate::events::REPOSITORY_UPDATED_TOPIC, &push_event(repo_id, reference, &new)).await }
        };
        let calls = || starter.calls.lock().unwrap().clone();
        let settings = metadata::PostgresValidationAutostartRepository::new(state.db_pool.clone());

        // Never configured: off.
        assert!(matches!(handle("refs/heads/auto-branch", tip.clone()).await, crate::dlq::HandlerOutcome::Handled));
        assert!(calls().is_empty(), "a repository that never opted in was validated");

        // Configured but off: the image alone starts nothing.
        settings.set(repo_id, metadata::ValidationAutostart { enabled: false, image: Some("registry/rust:1".into()) }, "admin").await.unwrap();
        handle("refs/heads/auto-branch", tip.clone()).await;
        assert!(calls().is_empty(), "a switched-off repository was validated");

        // On: the draft merge request's branch is validated for its author.
        settings.set(repo_id, metadata::ValidationAutostart { enabled: true, image: Some("registry/rust:1".into()) }, "admin").await.unwrap();
        assert!(matches!(handle("refs/heads/auto-branch", tip.clone()).await, crate::dlq::HandlerOutcome::Handled));
        assert_eq!(calls(), vec![(tip.clone(), "registry/rust:1".to_owned(), author.clone(), "autostart:auto-branch".to_owned())], "draft merge request {mr_id}");

        // A redelivery asks again under the same key, so the reservation dedupes it.
        handle("refs/heads/auto-branch", tip.clone()).await;
        assert_eq!(calls().len(), 2);
        assert_eq!(calls()[0].3, calls()[1].3, "a redelivery must carry the same idempotency key");

        // Nothing for: a branch without a merge request, a tag, a deletion.
        let before = calls().len();
        handle("refs/heads/no-merge-request", tip.clone()).await;
        handle("refs/tags/v1", tip.clone()).await;
        handle("refs/heads/auto-branch", "0".repeat(40)).await;
        assert_eq!(calls().len(), before, "a push with nobody to show the result to started a validation");

        // A merge request from this repository into another one is a fork flow: the trigger does not run foreign branches for it.
        let other: Uuid = sqlx::query_scalar("SELECT id FROM repository WHERE id <> $1 LIMIT 1").bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $3, 'fork-branch', 'fork', 'someone')")
            .bind(Uuid::new_v4()).bind(other).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        handle("refs/heads/fork-branch", tip.clone()).await;
        assert_eq!(calls().len(), before, "a merge request into another repository was validated");

        // A closed merge request is not an audience.
        state.merge_requests.close(mr_id.parse().unwrap()).await.unwrap();
        handle("refs/heads/auto-branch", tip).await;
        assert_eq!(calls().len(), before, "a closed merge request was validated");
    }

    struct RefusingStarter;

    #[async_trait::async_trait]
    impl crate::validation_autostart_trigger::AutomaticStarter for RefusingStarter {
        async fn start(&self, _repo_id: RepoId, _sha: &str, _image: &str, _subject: &str, _key: &str) -> Result<agentgw::AutomaticValidationStart, crate::validation_autostart_trigger::StartFailure> {
            Err(crate::validation_autostart_trigger::StartFailure { retryable: false, message: "image is not usable".to_owned() })
        }
    }

    /// A push whose automatic validation is refused leaves a completed `neutral` `agent/validate` Check Run with the reason, not only a log
    /// line; a retryable failure leaves none (it is retried), and a successful start leaves no refusal.
    #[tokio::test]
    async fn a_refused_automatic_validation_is_recorded_as_a_neutral_check_run_with_the_reason() {
        let (state, repo_id, _author, _agent, _mr_id) = autostart_fixture(serde_json::json!([{"path": "a.txt", "content": "x\n"}])).await;
        let tip = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "auto-branch").await.unwrap().to_string();
        metadata::PostgresValidationAutostartRepository::new(state.db_pool.clone())
            .set(repo_id, metadata::ValidationAutostart { enabled: true, image: Some("registry/rust:1".into()) }, "admin").await.unwrap();
        let oid = common::Oid::new(tip.clone()).unwrap();

        let outcome = crate::validation_autostart_trigger::handle(&state, &RefusingStarter, crate::events::REPOSITORY_UPDATED_TOPIC, &push_event(repo_id, "refs/heads/auto-branch", &tip)).await;
        assert!(matches!(outcome, crate::dlq::HandlerOutcome::Handled));
        let runs = state.check_runs.list_check_runs(repo_id, &oid).await.unwrap();
        let run = runs.iter().find(|run| run.context == "agent/validate").unwrap_or_else(|| panic!("a refused start left no Check Run: {runs:?}"));
        assert_eq!(run.conclusion, Some(metadata::CheckConclusion::Neutral), "a refusal must never read as a pass");
        assert_eq!(run.details["stage"], serde_json::json!("not_started"));
        assert_eq!(run.details["reason"], serde_json::json!("image is not usable"));
    }

    /// Opening a draft creates a durable execution for its current tip. A push of that same SHA shares the reservation,
    /// and a later push cancels the older execution and starts one for the new tip.
    #[tokio::test]
    async fn opening_a_draft_validates_its_tip_and_a_later_push_supersedes_it() {
        let tasks = "tasks:\n  - id: t\n    type: test\n    command: [\"true\"]\n";
        let (state, repo_id, author, _agent, mr_id) = autostart_fixture(serde_json::json!([{"path": ".platform/tasks.yaml", "content": tasks}])).await;
        let settings = metadata::PostgresValidationAutostartRepository::new(state.db_pool.clone());
        settings.set(repo_id, metadata::ValidationAutostart { enabled: true, image: Some("registry/rust:1".into()) }, "admin").await.unwrap();
        let gateway = crate::background_tasks::plain_agent_gateway(&state);
        let executions = metadata::PostgresValidationExecutionRepository::new(state.db_pool.clone());
        let tip = |branch: &'static str| {
            let state = state.clone();
            async move { crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, branch).await.unwrap().to_string() }
        };

        let first = tip("auto-branch").await;
        let opened: String = sqlx::query_scalar("SELECT payload::text FROM outbox WHERE topic = 'merge-request-opened' AND event_key = $1")
            .bind(&mr_id).fetch_one(&state.db_pool).await.unwrap();
        let outcome = crate::validation_autostart_trigger::handle(&state, &gateway, crate::events::MERGE_REQUEST_OPENED_TOPIC, opened.as_bytes()).await;
        assert!(matches!(outcome, crate::dlq::HandlerOutcome::Handled), "opening a draft must start validation");
        let listed = executions.list_in_repo(repo_id, 10).await.unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].implementation_sha, first);
        let first_id = listed[0].id;
        let runs = state.check_runs.list_check_runs(repo_id, &common::Oid::new(first.clone()).unwrap()).await.unwrap();
        assert!(runs.iter().any(|run| run.context == "agent/validate"), "no agent/validate Check Run for the initial MR tip: {runs:?}");
        let subject: String = sqlx::query_scalar("SELECT subject FROM validation_execution WHERE id = $1").bind(first_id).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(subject, author, "the run must carry the standing of the merge request's author");

        // Redelivery and a push for the same SHA both reuse the initial reservation.
        crate::validation_autostart_trigger::handle(&state, &gateway, crate::events::MERGE_REQUEST_OPENED_TOPIC, opened.as_bytes()).await;
        crate::validation_autostart_trigger::handle(&state, &gateway, crate::events::REPOSITORY_UPDATED_TOPIC, &push_event(repo_id, "refs/heads/auto-branch", &first)).await;
        assert_eq!(executions.list_in_repo(repo_id, 10).await.unwrap().len(), 1, "duplicate MR or push event started a second validation");

        // A new push: one more commit on the branch.
        let old_tip = common::Oid::new(first.clone()).unwrap();
        let tree = state.git_backend.write_tree_with_files(repo_id, old_tip.clone(), &[git::FileOp::Write { path: "b.txt".into(), mode: git::FileMode::Regular, content: b"b\n".to_vec() }]).await.unwrap();
        let new_commit = state.git_backend.create_commit(repo_id, tree, std::slice::from_ref(&old_tip), git::Signature { name: "A".into(), email: "a@example.com".into() }, "second").await.unwrap();
        state.git_backend.update_ref(repo_id, "refs/heads/auto-branch", old_tip, new_commit.clone()).await.unwrap();
        let second = new_commit.to_string();
        crate::validation_autostart_trigger::handle(&state, &gateway, crate::events::REPOSITORY_UPDATED_TOPIC, &push_event(repo_id, "refs/heads/auto-branch", &second)).await;
        // A delayed push for the original tip must leave the latest execution active.
        crate::validation_autostart_trigger::handle(&state, &gateway, crate::events::REPOSITORY_UPDATED_TOPIC, &push_event(repo_id, "refs/heads/auto-branch", &first)).await;

        let listed = executions.list_in_repo(repo_id, 10).await.unwrap();
        assert_eq!(listed.len(), 2, "{listed:?}");
        let status_of = |id: Uuid| listed.iter().find(|row| row.id == id).map(|row| row.status.clone()).unwrap();
        let old_status = status_of(first_id);
        assert!(old_status == "cancelled" || old_status == "cancelling", "the older commit's validation kept running: {old_status}");
        let newest = listed.iter().find(|row| row.implementation_sha == second).unwrap_or_else(|| panic!("no validation for the new tip: {listed:?}"));
        assert!(["queued", "preparing", "running"].contains(&newest.status.as_str()), "the new tip's validation is not active: {}", newest.status);
    }

    /// durable-validation-runtime REQ-VAL-001/002: an agent inside a run checks its branch itself. The run grant carries
    /// `start_validation` and the two read tools, the run risk policy lets the start through, and a repository the grant does
    /// not cover stays refused.
    #[tokio::test]
    async fn a_run_grant_starts_and_reads_a_validation_of_its_own_repository() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let output = |answer: &serde_json::Value| answer["result"]["structuredContent"].clone();
        let agent = fixture.agent_bearer.clone();
        let operations = call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id = output(&operations)["repository_change_id"].as_str().unwrap_or_else(|| panic!("{operations}")).to_owned();
        let created = call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "check my branch", "repository_change_id": change_id})).await;
        let task_id: Uuid = output(&created)["id"].as_str().unwrap_or_else(|| panic!("{created}")).parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "val-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{run}")));
        let run_id = run["id"].as_str().unwrap().to_owned();

        let started = call(grant.clone(), "start_validation", serde_json::json!({"repo_id": repo, "ref": "main", "image": "any-image", "command": ["true"], "agent_run_id": run_id})).await;
        let execution_id = output(&started)["execution_id"].as_str().unwrap_or_else(|| panic!("a run could not start a validation: {started}")).to_owned();
        let read = call(grant.clone(), "get_validation_execution", serde_json::json!({"repo_id": repo, "execution_id": execution_id})).await;
        assert_eq!(output(&read)["execution_id"], serde_json::json!(execution_id), "{read}");
        let listed = call(grant.clone(), "list_validation_executions", serde_json::json!({"repo_id": repo})).await;
        assert_eq!(output(&listed)["executions"].as_array().map(Vec::len), Some(1), "{listed}");

        let elsewhere = call(grant, "start_validation", serde_json::json!({"repo_id": Uuid::new_v4(), "ref": "main", "image": "any-image", "command": ["true"]})).await;
        assert!(elsewhere["error"].is_object() || elsewhere["result"]["isError"] == serde_json::json!(true), "a run started a validation in a repository its grant does not cover: {elsewhere}");
    }

    /// durable-validation-runtime 2.4 (cancel): a person stops a queued validation over REST. The execution ends `cancelled`, its
    /// `agent/validate` Check Run ends `cancelled`, a reader cannot do it, and another repository
    /// cannot see the execution. The MCP tool `cancel_validation` does the same through the same code.
    #[tokio::test]
    async fn a_queued_validation_is_cancelled_over_rest_and_over_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Cancel Org", common::OrgSlug::new(format!("cancel_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("cancel-{}", Uuid::new_v4().simple())).await;
        let other_repo_id = create_repo_in_org(&state, org_id, &format!("cancel-other-{}", Uuid::new_v4().simple())).await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let subject = format!("cancel-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let token = auth::pat::create_agent(&state.db_pool, &subject, "cancel agent", None).await.unwrap().token;
        let agent = format!("Bearer {token}");
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let reader_subject = format!("cancel-reader-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &reader_subject, metadata::Role::Reader, metadata::Effect::Allow).await;
        let reader = basic(&auth::pat::create(&state.db_pool, &reader_subject, "reader", None).await.unwrap().token);
        let maintainer = basic(&token);
        let pool = state.db_pool.clone();
        let check_runs = state.check_runs.clone();
        let app = build_app(state);
        let args = |tag: &str| serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "main", "image": "any-image", "command": ["true", tag]});

        // Nothing leases the execution here (no dispatcher runs in this state), so it stays queued.
        let session = mcp_initialize(&app).await;
        let started = mcp_call_tool(&app, &session, Some(&agent), "start_validation", args("one")).await;
        let first = started["result"]["structuredContent"]["execution_id"].as_str().unwrap_or_else(|| panic!("{started}")).to_owned();
        let sha = started["result"]["structuredContent"]["implementation_sha"].as_str().unwrap().to_owned();
        let url = format!("/repos/{repo_id}/validation-executions/{first}/cancel");

        let (status, _) = post_json_as(&app, Some(&reader), &url, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a reader must not cancel");
        let (status, _) = post_json_as(&app, None, &url, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = post_json_as(&app, Some(&maintainer), &format!("/repos/{other_repo_id}/validation-executions/{first}/cancel"), serde_json::json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "another repository must not reach the execution");

        let (status, body) = post_json_as(&app, Some(&maintainer), &url, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // The test process runs a real dispatcher against this database: within 2 s it may have leased the queued execution (no cluster
        // here, so it never finishes it). Then the answer is `cancelling`, and the Check Run is not this call's to end.
        let first_status = body["status"].as_str().unwrap_or_default().to_owned();
        assert!(first_status == "cancelled" || first_status == "cancelling", "{body}");
        let (status, one) = get_json_as(&app, Some(&maintainer), &format!("/repos/{repo_id}/validation-executions/{first}")).await;
        assert_eq!((status, one["status"].clone()), (StatusCode::OK, serde_json::json!(first_status)), "{one}");
        if first_status == "cancelled" {
            let runs = check_runs.list_check_runs(repo_id, &common::Oid::new(sha.clone()).unwrap()).await.unwrap();
            let validate = runs.iter().find(|run| run.context == "agent/validate").unwrap_or_else(|| panic!("no agent/validate check run: {runs:?}"));
            assert_eq!(validate.conclusion.as_ref().map(|c| c.as_str()), Some("cancelled"), "the Check Run still says the validation is pending: {validate:?}");
        }
        let (again_status, again) = post_json_as(&app, Some(&maintainer), &url, serde_json::json!({})).await;
        assert_eq!((again_status, again["status"].clone()), (StatusCode::OK, serde_json::json!(first_status)), "a second cancel is the same answer: {again}");

        // A second execution of the same principal starts, and the MCP tool stops it the same way. (The slot release itself is proved
        // in `metadata`, where the quota limit is 1.)
        let session = mcp_initialize(&app).await;
        let second = mcp_call_tool(&app, &session, Some(&agent), "start_validation", args("two")).await;
        let second_id = second["result"]["structuredContent"]["execution_id"].as_str().unwrap_or_else(|| panic!("the cancelled execution kept the quota: {second}")).to_owned();
        let stopped = mcp_call_tool(&app, &session, Some(&agent), "cancel_validation", serde_json::json!({"repo_id": repo_id.as_uuid(), "execution_id": second_id})).await;
        let stopped_status = stopped["result"]["structuredContent"]["status"].as_str().unwrap_or_default();
        assert!(stopped_status == "cancelled" || stopped_status == "cancelling", "{stopped}");
        let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM validation_execution WHERE repo_id = $1 AND status IN ('cancelled', 'cancelling')").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 2);
    }

    /// durable-validation-runtime 2.4 (slice 2): a validation belongs to the merge request whose commits it checks. The open merge
    /// request lists it; merging or closing the merge request stops it (queued: ends at once, with its Check Run); a validation of a
    /// commit outside the merge request is left alone.
    #[tokio::test]
    async fn a_validation_of_a_merge_request_is_listed_with_it_and_stopped_when_it_is_merged_or_closed() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Bound Org", common::OrgSlug::new(format!("bound_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("bound-{}", Uuid::new_v4().simple())).await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let subject = format!("bound-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let token = auth::pat::create_agent(&state.db_pool, &subject, "bound agent", None).await.unwrap().token;
        let agent = format!("Bearer {token}");
        let human_subject = format!("bound-human-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &human_subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let human = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", auth::pat::create(&state.db_pool, &human_subject, "human", None).await.unwrap().token)));
        let bystander_subject = format!("bound-bystander-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &bystander_subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let bystander = format!("Bearer {}", auth::pat::create_agent(&state.db_pool, &bystander_subject, "bystander", None).await.unwrap().token);
        // As on the real `main`: one required context, and a `agent/validate` Check Run is not it (with no required context the gate
        // would count every reported check, and the pending validation itself would block the merge).
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, false, 0, 0, &["architecture/conformance".to_string()], &[]).await.unwrap();
        let check_runs = state.check_runs.clone();
        let app = build_app(state);
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let output = |answer: &serde_json::Value| answer["result"]["structuredContent"].clone();
        let image = "any-image";

        // A merge request with one commit of its own, and a validation of a commit that is not part of it.
        let propose = |branch: &'static str| {
            let agent = agent.clone();
            async move {
                let proposed = call(agent.clone(), "propose_file_change", serde_json::json!({
                    "repo_id": repo_id.as_uuid(), "new_branch": branch, "files": [{"path": format!("{branch}.txt"), "content": "x\n"}], "message": branch,
                    "author_name": "Bound Agent", "author_email": "bound@example.com",
                })).await;
                assert_eq!(output(&proposed)["branch"], serde_json::json!(branch), "{proposed}");
                let opened = call(agent, "open_merge_request", serde_json::json!({"repo_id": repo_id.as_uuid(), "source_branch": branch, "target_branch": "main", "title": branch, "is_draft": false})).await;
                output(&opened)["id"].as_str().unwrap_or_else(|| panic!("{opened}")).to_owned()
            }
        };
        let mr_merge = propose("bound-merge").await;
        let control = output(&call(bystander.clone(), "start_validation", serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "main", "image": image, "command": ["true"]})).await)["execution_id"].as_str().unwrap().to_owned();
        let started = output(&call(agent.clone(), "start_validation", serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "bound-merge", "image": image, "command": ["true"]})).await);
        let bound = started["execution_id"].as_str().unwrap_or_else(|| panic!("{started}")).to_owned();
        let bound_sha = started["implementation_sha"].as_str().unwrap().to_owned();
        check_runs.upsert_check_run(repo_id, &common::Oid::new(bound_sha.clone()).unwrap(), "architecture/conformance", metadata::CheckStatus::Completed, Some(metadata::CheckConclusion::Success), serde_json::json!({}), None, &[]).await.unwrap();

        let (status, listed) = get_json_as(&app, Some(&human), &format!("/repos/{repo_id}/merge-requests/{mr_merge}/validation-executions")).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let ids: Vec<&str> = listed.as_array().unwrap_or_else(|| panic!("{listed}")).iter().filter_map(|row| row["execution_id"].as_str()).collect();
        assert_eq!(ids, vec![bound.as_str()], "the merge request lists the validation of its own commit and not the one of main: {listed}");

        let (status, merged) = post_json_as(&app, Some(&human), &format!("/repos/{repo_id}/merge-requests/{mr_merge}/merge?delete_source_branch=true"), serde_json::json!({})).await;
        assert_eq!((status, merged["status"].clone()), (StatusCode::OK, serde_json::json!("merged")), "{merged}");
        let (status, branches) = get_json_as(&app, Some(&human), &format!("/repos/{repo_id}/branches")).await;
        assert_eq!(status, StatusCode::OK, "{branches}");
        assert!(
            !branches.as_array().unwrap().iter().any(|b| b["name"] == "refs/heads/bound-merge"),
            "the merge request's own delete_source_branch flag removes the source branch server-side: {branches}"
        );
        let status_of = |id: String| {
            let app = app.clone();
            let human = human.clone();
            async move { get_json_as(&app, Some(&human), &format!("/repos/{repo_id}/validation-executions/{id}")).await.1["status"].clone() }
        };
        // The test process runs a real dispatcher against this database: within 2 s it may have leased a queued execution (no cluster
        // here, so it never finishes it). A leased one is marked `cancelling`; a queued one ends `cancelled` with its Check Run.
        let bound_status = status_of(bound.clone()).await;
        assert!(bound_status == "cancelled" || bound_status == "cancelling", "the merge left its validation running: {bound_status}");
        let control_status = status_of(control.clone()).await;
        assert!(control_status == "queued" || control_status == "preparing", "a validation of a commit outside the merge request was touched: {control_status}");
        if bound_status == "cancelled" {
            let runs = check_runs.list_check_runs(repo_id, &common::Oid::new(bound_sha).unwrap()).await.unwrap();
            assert_eq!(runs.iter().find(|run| run.context == "agent/validate").and_then(|run| run.conclusion.as_ref().map(|c| c.as_str())), Some("cancelled"), "{runs:?}");
        }

        // Closing stops it too.
        let mr_close = propose("bound-close").await;
        let started = output(&call(agent.clone(), "start_validation", serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "bound-close", "image": image, "command": ["true"]})).await);
        let closing = started["execution_id"].as_str().unwrap_or_else(|| panic!("{started}")).to_owned();
        let (status, closed) = post_json_as(&app, Some(&human), &format!("/repos/{repo_id}/merge-requests/{mr_close}/close"), serde_json::json!({})).await;
        assert_eq!((status, closed["status"].clone()), (StatusCode::OK, serde_json::json!("closed")), "{closed}");
        let closing_status = status_of(closing).await;
        assert!(closing_status == "cancelled" || closing_status == "cancelling", "closing left its validation running: {closing_status}");
        let control_status = status_of(control).await;
        assert!(control_status == "queued" || control_status == "preparing", "{control_status}");
    }

    /// agent-coding-iteration ACI28 path B (task 3.7, REQ-ACI-015, REQ-ACI-022): the declared check
    /// of a task's requirement runs on the attempt's base in the validation Job, leaves its Check Run
    /// on that exact SHA, and its verdict is read from the Job's log: red, green, or no test at all.
    /// A task whose requirements declare nothing gets no check (path A). A chain stopped on a check
    /// that proves nothing blocks its task for clarification.
    #[tokio::test]
    async fn the_declared_check_of_a_task_runs_on_its_base_and_its_log_decides_the_verdict() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        // The validation Job, without a cluster: the answer check reports what `answer_log` holds,
        // the empty check's filter matches no test and exits 0.
        let answer_log = Arc::new(std::sync::Mutex::new((false, "test answer_is_exact ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out\n")));
        let jobs = Arc::new(std::sync::Mutex::new(Vec::<(String, Vec<Vec<String>>)>::new()));
        let (log, seen) = (answer_log.clone(), jobs.clone());
        state.validation_job_runner = Some(Arc::new(move |sha: String, _image: String, commands: Vec<agentgw::ValidationCommand>| {
            let commands: Vec<Vec<String>> = commands.into_iter().map(|command| command.command).collect();
            seen.lock().unwrap().push((sha, commands.clone()));
            let (succeeded, logs) = if commands.iter().flatten().any(|part| part == "answer_is_exact") {
                *log.lock().unwrap()
            } else {
                (true, "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out\n")
            };
            Box::pin(async move {
                Ok(agentgw::ValidateProposedChangeOutput {
                    execution_id: None,
                    succeeded,
                    outcome: if succeeded { "completed".into() } else { "job failed".into() },
                    logs: logs.to_owned(),
                    sandbox_profile: "isolated".into(),
                    implementation_sha: None,
                    check_context: None,
                    evidence_url: None,
                    task_id: None,
                    reused_identities: Vec::new(),
                    source_execution_ids: Vec::new(),
                })
            })
        }));
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Decl Org", common::OrgSlug::new(format!("decl_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("decl-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().to_str().unwrap();
        for args in [&["init", "--initial-branch=main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "T"]] {
            run_git(args, dir).await;
        }
        let write = |path: &str, text: &str| {
            let full = work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        };
        write("openspec/changes/decl-change/proposal.md", "# Proposal\n");
        // The checklist is already pushed (the adopt tool's contract); its line bytes
        // parse to exactly the store rows below (the unified content check).
        write("openspec/changes/decl-change/tasks.md", "## Work\n- [ ] 1.1 Make the answer exact (Sonnet; REQ-DECL-001; proof: the declared check)\n- [ ] 1.2 Keep empty (Sonnet; REQ-DECL-002; proof: the declared check)\n- [ ] 1.3 Loosen (Sonnet; REQ-DECL-003; proof: a test the attempt writes)\n");
        write(
            "openspec/changes/decl-change/specs/demo/spec.md",
            "## ADDED Requirements\n\n### Requirement: Answer\n<!-- id: REQ-DECL-001 -->\nThe answer MUST be 42.\n\n#### Scenario: Answer checked\n<!-- acceptance: required -->\n<!-- verify: context=ci/decl/answer -->\n- **WHEN** asked\n- **THEN** 42\n\n\
             ### Requirement: Empty\n<!-- id: REQ-DECL-002 -->\nEmpty MUST hold.\n\n#### Scenario: Empty checked\n<!-- acceptance: required -->\n<!-- verify: context=ci/decl/empty -->\n- **WHEN** e\n- **THEN** e\n\n\
             ### Requirement: Loose\n<!-- id: REQ-DECL-003 -->\nLoose MUST hold.\n\n#### Scenario: Loose described\n- **WHEN** l\n- **THEN** l\n",
        );
        write(
            ".platform/tasks.yaml",
            "tasks:\n  - id: answer\n    type: test\n    contexts: [ci/decl/answer]\n    command: [\"cargo\", \"test\", \"-p\", \"demo\", \"answer_is_exact\"]\n  - id: empty\n    type: test\n    contexts: [ci/decl/empty]\n    command: [\"cargo\", \"test\", \"-p\", \"demo\", \"ghost\"]\n",
        );
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the change"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let base_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("decl-system-{system_id}")).bind(format!("decl_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&base_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'decl-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&base_sha).execute(&pool).await.unwrap();
        for (position, number, text) in [(0, "1.1", "Make the answer exact (Sonnet; REQ-DECL-001; proof: the declared check)"), (1, "1.2", "Keep empty (Sonnet; REQ-DECL-002; proof: the declared check)"), (2, "1.3", "Loosen (Sonnet; REQ-DECL-003; proof: a test the attempt writes)")] {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Work', $3, $4, false, $5)").bind(Uuid::new_v4()).bind(spec_change_id).bind(number).bind(text).bind(position).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        let subject = format!("decl-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "decl agent", None).await.unwrap().token);
        let judge = state.clone();
        let app = build_app(state);
        // ACI28 / REQ-ACI-022 (task 9.1): whether the platform vouches for a run's `verified_noop`.
        let legitimate = |run_id: &str| {
            let (judge, run_id) = (judge.clone(), run_id.parse::<Uuid>().unwrap());
            async move { managed_job_intents::verified_noop_is_legitimate(&judge, repo_id, run_id).await.unwrap() }
        };
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let adopted = call(agent.clone(), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "decl-change", "repo_id": repo_id.as_uuid()})).await;
        let repository_change_id = adopted["result"]["structuredContent"]["repository_change_id"].as_str().unwrap_or_else(|| panic!("adoption failed: {adopted}")).to_owned();
        // SDEL L1: adoption itself holds the change for an authorized execution release.
        judge.agent_tasks.release_execution_for_change(repository_change_id.parse().unwrap(), repo_id, "decl-test", "test execution release").await.unwrap();
        let attempt = |number: &'static str| {
            let (pool, call, agent, repository_change_id) = (pool.clone(), call, agent.clone(), repository_change_id.clone());
            async move {
                let task: Uuid = sqlx::query_scalar("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = $2 AND s.spec_change_id = $3").bind(repo_id.as_uuid()).bind(number).bind(spec_change_id).fetch_one(&pool).await.unwrap();
                let claimed = call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task})).await;
                assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
                let created = call(agent, "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "decl-test", "repository_change_id": repository_change_id, "agent_task_id": task})).await;
                let run = created["result"]["structuredContent"].clone();
                let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
                (task, run["id"].as_str().unwrap().to_owned(), grant)
            }
        };
        let prove = |grant: String, run_id: String, image: Option<&'static str>| call(grant, "prove_task_evidence", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "ref": "main", "image": image}));

        // 1.1: the declared check fails on the base -- red, recorded on that exact SHA.
        let (task_1_1, run_id, grant) = attempt("1.1").await;
        let missing_image = prove(grant.clone(), run_id.clone(), None).await;
        assert!(missing_image["error"]["message"].as_str().is_some_and(|message| message.contains("needs a validation image")), "a declared check cannot run without an image: {missing_image}");
        let red_reply = prove(grant.clone(), run_id.clone(), Some("validation:latest")).await;
        let red = &red_reply["result"]["structuredContent"];
        assert!(red.is_object(), "{red_reply}");
        assert_eq!(red["sha"], base_sha.as_str(), "{red}");
        let checks = red["checks"].as_array().unwrap_or_else(|| panic!("{red}"));
        assert_eq!(checks.len(), 1, "only the task's own requirement is checked: {red}");
        assert_eq!((checks[0]["verdict"].as_str(), checks[0]["tests_run"].as_u64(), checks[0]["requirement_id"].as_str()), (Some("red"), Some(1), Some("REQ-DECL-001")), "{red}");
        assert_eq!(checks[0]["commands"], serde_json::json!([["cargo", "test", "-p", "demo", "answer_is_exact"]]));
        let context = checks[0]["check_context"].as_str().unwrap().to_owned();
        assert!(context.starts_with("acceptance/") && context.ends_with("/ci/decl/answer"), "{context}");
        let (recorded_sha, conclusion): (String, Option<String>) = sqlx::query_as("SELECT sha, conclusion FROM mr_status_check WHERE repo_id = $1 AND context = $2").bind(repo_id.as_uuid()).bind(&context).fetch_one(&pool).await.unwrap();
        assert_eq!(recorded_sha, base_sha, "the platform's own Check Run sits on the base SHA");
        assert_ne!(conclusion.as_deref(), Some("success"));
        assert!(jobs.lock().unwrap().iter().all(|(sha, _)| sha == &base_sha));
        assert!(!legitimate(&run_id).await, "a declared check that fails on the base does not make a no-op legitimate");

        // The same check passing on the base: green (a legitimate no-op for the worker).
        *answer_log.lock().unwrap() = (true, "test answer_is_exact ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out\n");
        // A run proves a task on a commit once (one validation execution per run, check and SHA, so a repeated
        // call never starts a second Job): the retry that finds the base green is a new run of the same task.
        let retry = call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "decl-test", "repository_change_id": repository_change_id, "agent_task_id": task_1_1})).await;
        let retry_run = retry["result"]["structuredContent"].clone();
        let grant = format!("Bearer {}", retry_run["grant_token"].as_str().unwrap_or_else(|| panic!("the retry run must be created: {retry}")));
        let run_id = retry_run["id"].as_str().unwrap().to_owned();
        let green = prove(grant, run_id.clone(), Some("validation:latest")).await;
        assert_eq!(green["result"]["structuredContent"]["checks"][0]["verdict"], "green", "{green}");
        assert!(legitimate(&run_id).await, "the platform recorded the declared check green on the attempt's base: the no-op is legitimate");
        // What ties the check to the attempt is the platform's own record that it proved the task on that commit.
        sqlx::query("DELETE FROM agent_provenance WHERE agent_run_id = $1 AND action = 'prove_task_evidence'").bind(run_id.parse::<Uuid>().unwrap()).execute(&pool).await.unwrap();
        assert!(!legitimate(&run_id).await, "a green Check Run alone, with no record that the platform proved this attempt's base, is not vouching");

        // 1.2: the declared filter matches no test and the Job exits 0 -- not green.
        let (empty_task, run_id, grant) = attempt("1.2").await;
        let empty = prove(grant.clone(), run_id.clone(), Some("validation:latest")).await;
        assert_eq!(empty["result"]["structuredContent"]["checks"][0]["verdict"], "no_tests", "{empty}");
        assert!(!legitimate(&run_id).await, "a check that exited 0 without running a test is not green evidence");
        // The worker cannot supply what only the platform may record: `acceptance/*` is closed to callers that report checks.
        let forged_context = empty["result"]["structuredContent"]["checks"][0]["check_context"].as_str().unwrap().to_owned();
        let forged = call(grant.clone(), "post_check_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "sha": base_sha, "context": forged_context, "status": "completed", "conclusion": "success",
            "details_json": {"implementation_sha": base_sha, "scenario_key": forged_context.split('/').nth(1).unwrap(), "requirement_id": "REQ-DECL-002", "verification_context": "ci/decl/empty", "task_id": "empty",
                             "logs": "test ghost ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"},
        })).await;
        assert!(forged["error"]["message"].as_str().is_some_and(|message| message.contains("reserved")), "a reported acceptance check must be refused: {forged}");
        assert!(!legitimate(&run_id).await, "a refused report changes nothing");
        // Its chain stops for clarification, and only with the class that justifies it.
        for (class, accepted) in [("test_failed", false), ("evidence_invalid", true)] {
            let stopped = call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "failed", "summary": "the declared check ran no test", "outcome": "needs_clarification", "failure": {"class": class, "data": {}}})).await;
            assert_eq!(stopped["result"]["structuredContent"].is_object(), accepted, "{class}: {stopped}");
        }
        let (status, reason): (String, Option<String>) = sqlx::query_as("SELECT status, blocked_reason FROM agent_task WHERE id = $1").bind(empty_task).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(), reason.as_deref()), ("blocked", Some("clarification")));

        // 1.3: its requirement declares nothing -- no check, no Job, path A.
        let jobs_before = jobs.lock().unwrap().len();
        let (loose_task, run_id, grant) = attempt("1.3").await;
        assert!(!legitimate(&run_id).await, "an attempt the platform never proved anything for has no legitimate no-op");
        let none = prove(grant.clone(), run_id.clone(), None).await;
        let none = &none["result"]["structuredContent"];
        assert_eq!((none["checks"].as_array().map(Vec::len), none.get("invalid")), (Some(0), None), "{none}");
        assert_eq!(jobs.lock().unwrap().len(), jobs_before);
        assert!(!legitimate(&run_id).await, "a task that declares no check has nothing the platform could have proved");

        // Path A's other end (task 3.6): the attempt could not express the task's proof as a test. Its
        // chain stops for a person -- and only with the class that justifies it -- and the task text is untouched.
        let description_before: String = sqlx::query_scalar("SELECT description FROM agent_task WHERE id = $1").bind(loose_task).fetch_one(&pool).await.unwrap();
        for (class, accepted) in [("no_edit", false), ("unclear_task", true)] {
            let stopped = call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "failed", "summary": "the proof is a page a person looks at", "outcome": "needs_clarification", "failure": {"class": class, "data": {"reason": "not a test"}}})).await;
            assert_eq!(stopped["result"]["structuredContent"].is_object(), accepted, "{class}: {stopped}");
        }
        let (status, reason, description): (String, Option<String>, String) = sqlx::query_as("SELECT status, blocked_reason, description FROM agent_task WHERE id = $1").bind(loose_task).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(), reason.as_deref()), ("blocked", Some("clarification")));
        assert_eq!(description, description_before, "asking a person never rewrites the task");
        let (class, outcome): (String, Option<String>) = sqlx::query_as("SELECT f.class, r.outcome FROM agent_run r JOIN agent_run_failure f ON f.run_id = r.id WHERE r.id = $1").bind(run_id.parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!((class.as_str(), outcome.as_deref()), ("unclear_task", Some("needs_clarification")));
    }

    /// REQ-ACI-022: `acceptance/*` Check Runs are what the platform's own validation records, and a
    /// verified no-op is judged by them, so the REST route that reports Check Runs refuses the prefix for
    /// every caller -- while an ordinary context is still accepted.
    #[tokio::test]
    async fn the_rest_check_run_route_refuses_the_platform_only_acceptance_prefix() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Reserved Org", common::OrgSlug::new(format!("reserved_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("reserved-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let sha = "a".repeat(40);
        let uri = format!("/repos/{repo_id}/commits/{sha}/check-runs");
        let report = |context: &str| serde_json::json!({ "context": context, "status": "completed", "conclusion": "success", "details_json": {} });

        let (status, body) = post_json_as(&app, Some(&alice), &uri, report("acceptance/abc/ci/x")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.as_str().is_some_and(|message| message.contains("reserved")), "{body}");
        let (status, body) = post_json_as(&app, Some(&alice), &uri, report("ci/build")).await;
        assert!(status.is_success(), "an ordinary context is still reportable: {status} {body}");
    }

    #[tokio::test]
    async fn check_run_logs_require_authentication_and_repository_read_access() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Build Log Access Org", common::OrgSlug::new(format!("buildlogaccess_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("buildlogaccess-{}", Uuid::new_v4().simple())).await;
        let sha = "a".repeat(40);
        let uri = format!("/repos/{repo_id}/commits/{sha}/check-runs");
        let log_secret = "PRIVATE_BUILD_LOG_MUST_NOT_LEAK";

        let owner_auth = authenticated_as(&pool, "build-log-owner").await;
        bind_and_invalidate(&state, org_id, "build-log-owner", metadata::Role::Owner, metadata::Effect::Allow).await;
        let reader_auth = authenticated_as(&pool, "build-log-reader").await;
        bind_and_invalidate(&state, org_id, "build-log-reader", metadata::Role::Reader, metadata::Effect::Allow).await;
        let denied_auth = authenticated_as(&pool, "build-log-no-access").await;
        let app = build_app(state);

        let (status, body) = post_json_as(&app, Some(&owner_auth), &uri, serde_json::json!({
            "context": "build-task/private",
            "status": "completed",
            "conclusion": "failure",
            "details_json": { "logs": log_secret }
        })).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let anonymous = app.clone().oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        assert!(anonymous.headers().contains_key(axum::http::header::WWW_AUTHENTICATE), "401 must advertise the authentication challenge");
        let anonymous_body = axum::body::to_bytes(anonymous.into_body(), usize::MAX).await.unwrap();
        assert!(!String::from_utf8_lossy(&anonymous_body).contains(log_secret), "anonymous response exposed build logs");

        let (status, denied_body) = get_json_as(&app, Some(&denied_auth), &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "valid credentials without repo read permission must get 403: {denied_body}");
        assert!(!denied_body.to_string().contains(log_secret), "forbidden response exposed build logs: {denied_body}");

        let (status, readable_body) = get_json_as(&app, Some(&reader_auth), &uri).await;
        assert_eq!(status, StatusCode::OK, "a repository reader must be able to see check runs: {readable_body}");
        assert_eq!(readable_body[0]["details_json"]["logs"], log_secret);
    }

    #[tokio::test]
    async fn check_run_list_truncates_long_build_logs_by_record_and_preserves_the_tail() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Build Log Limit Org", common::OrgSlug::new(format!("buildloglimit_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("buildloglimit-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let sha = "a".repeat(40);
        let uri = format!("/repos/{repo_id}/commits/{sha}/check-runs");
        let logs = (0..2501).map(|index| format!("record-{index:04}")).collect::<Vec<_>>().join("\n");

        let (status, body) = post_json_as(&app, Some(&alice), &uri, serde_json::json!({
            "context": "build-task/native",
            "status": "completed",
            "conclusion": "success",
            "details_json": { "logs": logs }
        })).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) = get_json_as(&app, Some(&alice), &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let details = &body[0]["details_json"];
        let returned: Vec<_> = details["logs"].as_str().unwrap().lines().collect();
        assert_eq!(returned.len(), 1000, "keep the first 200 and last 800 records");
        assert_eq!((returned.first().copied(), returned.get(199).copied()), (Some("record-0000"), Some("record-0199")));
        assert_eq!((returned.get(200).copied(), returned.last().copied()), (Some("record-1701"), Some("record-2500")));
        assert_eq!(details["truncated"], true);
        assert_eq!(details["omitted_records"], 1501);
    }

    #[tokio::test]
    async fn check_run_list_preserves_short_and_exact_limit_build_logs_with_zero_omitted_records() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Build Log Boundary Org", common::OrgSlug::new(format!("buildlogboundary_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("buildlogboundary-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let sha = "a".repeat(40);
        let uri = format!("/repos/{repo_id}/commits/{sha}/check-runs");
        let short_logs = "one\ntwo\nthree";
        let exact_limit_logs = (0..2_000).map(|index| format!("record-{index:04}")).collect::<Vec<_>>().join("\n");

        for (context, logs) in [("build-task/short", short_logs.to_string()), ("build-task/exact-limit", exact_limit_logs.clone())] {
            let (status, body) = post_json_as(&app, Some(&alice), &uri, serde_json::json!({
                "context": context,
                "status": "completed",
                "conclusion": "success",
                "details_json": { "logs": logs }
            })).await;
            assert_eq!(status, StatusCode::OK, "{context}: {body}");
        }

        let (status, body) = get_json_as(&app, Some(&alice), &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for (context, expected_logs, expected_records) in [
            ("build-task/short", short_logs, 3),
            ("build-task/exact-limit", exact_limit_logs.as_str(), 2_000),
        ] {
            let details = &body.as_array().unwrap().iter().find(|run| run["context"] == context).unwrap()["details_json"];
            let returned_logs = details["logs"].as_str().unwrap();
            assert_eq!(returned_logs, expected_logs, "{context}: the full log must be preserved");
            assert_eq!(returned_logs.lines().count(), expected_records, "{context}: all records must be returned");
            assert_eq!(details["truncated"], false, "{context}");
            assert_eq!(details["omitted_records"], 0, "{context}");
        }
    }

    /// evidence-graph REQ-EVG-002, through the REST route a CI system uses: a completed report leaves one `check.completed` row in the
    /// evidence index, an unfinished one leaves none, and the source table answers as before.
    #[tokio::test]
    async fn a_check_reported_through_the_rest_route_leaves_evidence_once_it_completes() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Evidence Org", common::OrgSlug::new(format!("evidence_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("evidence-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let sha = "a".repeat(40);
        let uri = format!("/repos/{repo_id}/commits/{sha}/check-runs");
        let held = || async { sqlx::query_as::<_, (String, serde_json::Value)>("SELECT predicate_type, predicate FROM evidence WHERE repo_id = $1 ORDER BY produced_at, id").bind(repo_id.as_uuid()).fetch_all(&pool).await.unwrap() };

        let (status, body) = post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "context": "ci/test", "status": "in_progress", "details_json": {} })).await;
        assert!(status.is_success(), "{status} {body}");
        assert!(held().await.is_empty(), "a check in progress is no evidence");
        let (status, body) = post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "context": "ci/test", "status": "completed", "conclusion": "failure", "details_json": {} })).await;
        assert!(status.is_success(), "{status} {body}");
        assert_eq!(held().await, vec![("check.completed".to_string(), serde_json::json!({ "context": "ci/test", "conclusion": "failure" }))]);
        let (status, body) = post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "context": "ci/test", "status": "completed", "conclusion": "success", "details_json": {} })).await;
        assert!(status.is_success(), "{status} {body}");
        assert_eq!(held().await.len(), 2, "the second verdict is a second row");
    }

    /// REQ-AIP-006, task 4.4: a failed check becomes one rework task for an agent, with bounded evidence.
    /// Delivering the same failure again, even at the same moment, gives back that task; a failure on a new
    /// commit is a new attempt and a new task; a check that did not fail makes none. The route never retries
    /// the external operation itself.
    #[tokio::test]
    async fn a_failed_check_makes_one_bounded_rework_task_and_a_new_commit_makes_another() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Rework Org", common::OrgSlug::new(format!("rework_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("rework-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state.clone());
        let sha_a = "a".repeat(40);
        let sha_b = "b".repeat(40);
        let report = |sha: String, context: &'static str, status: &'static str, conclusion: Option<&'static str>, details: serde_json::Value| {
            let (app, alice) = (app.clone(), alice.clone());
            let repo = repo_id;
            async move {
                let (code, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo}/commits/{sha}/check-runs"), serde_json::json!({ "context": context, "status": status, "conclusion": conclusion, "details_json": details })).await;
                assert!(code.is_success(), "{code} {body}");
            }
        };
        let rework_tasks = || {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (Uuid, String, String, String, String, serde_json::Value)>(
                    "SELECT t.id, t.task_kind, t.status, r.source_sha, r.context, r.evidence FROM agent_rework_task r JOIN agent_task t ON t.id = r.task_id WHERE r.repo_id = $1 ORDER BY r.created_at, r.context",
                ).bind(repo_id.as_uuid()).fetch_all(&pool).await.unwrap()
            }
        };

        // A check that did not fail makes no task.
        report(sha_a.clone(), "ci/green", "completed", Some("success"), serde_json::json!({})).await;
        report(sha_a.clone(), "ci/running", "in_progress", None, serde_json::json!({})).await;
        assert!(rework_tasks().await.is_empty(), "only a completed failure makes a rework task");

        // A failure with a very large log: one open rework task, evidence bounded and marked as cut.
        let huge = serde_json::json!({ "summary": "2 tests failed", "log": "x".repeat(200_000) });
        report(sha_a.clone(), "ci/test", "completed", Some("failure"), huge.clone()).await;
        let tasks = rework_tasks().await;
        assert_eq!(tasks.len(), 1, "one failure, one rework task");
        let (first_task, kind, status, source_sha, context, evidence) = tasks[0].clone();
        assert_eq!((kind.as_str(), status.as_str(), source_sha.as_str(), context.as_str()), ("rework", "open", sha_a.as_str(), "ci/test"));
        assert_eq!(evidence["truncated"], true, "evidence over the limit is cut and says so");
        assert!(serde_json::to_vec(&evidence).unwrap().len() < 32 * 1024, "the stored evidence is bounded");
        assert_eq!(evidence["summary"], "2 tests failed", "what the agent needs first survives the cut");

        // The same failure delivered again, and at the same moment, is the same task.
        report(sha_a.clone(), "ci/test", "completed", Some("failure"), huge.clone()).await;
        tokio::join!(
            report(sha_a.clone(), "ci/lint", "completed", Some("failure"), serde_json::json!({ "summary": "lint" })),
            report(sha_a.clone(), "ci/lint", "completed", Some("failure"), serde_json::json!({ "summary": "lint" })),
            report(sha_a.clone(), "ci/lint", "completed", Some("failure"), serde_json::json!({ "summary": "lint" })),
        );
        let tasks = rework_tasks().await;
        assert_eq!(tasks.len(), 2, "a repeated or simultaneous delivery adds no second task: {:?}", tasks.iter().map(|t| (&t.4, &t.3)).collect::<Vec<_>>());
        assert!(tasks.iter().any(|t| t.0 == first_task && t.4 == "ci/test"), "the first task is still the one for ci/test");

        // The function behind the route says the same by itself: a failure gives back the task it made, and
        // a check that is not a completed failure gives none.
        let oid_a = common::Oid::new(sha_a.clone()).unwrap();
        let runs = state.check_runs.list_check_runs(repo_id, &oid_a).await.unwrap();
        let of = |context: &str| runs.iter().find(|run| run.context == context).cloned().unwrap();
        let again = crate::rework::ensure_for_check(&state, repo_id, &oid_a, &of("ci/test")).await.unwrap().expect("a failure has a task");
        assert_eq!(again.id, first_task, "the failure's own task comes back, not a new one");
        assert!(crate::rework::ensure_for_check(&state, repo_id, &oid_a, &of("ci/green")).await.unwrap().is_none(), "a success makes no task");
        assert!(crate::rework::ensure_for_check(&state, repo_id, &oid_a, &of("ci/running")).await.unwrap().is_none(), "a check still running makes no task");

        // The fix is a new commit; its failure is a new attempt and a new task, and the old one stays.
        report(sha_b.clone(), "ci/test", "completed", Some("failure"), serde_json::json!({ "summary": "still failing" })).await;
        let tasks = rework_tasks().await;
        assert_eq!(tasks.len(), 3, "a failure on a new commit is a new rework task");
        assert!(tasks.iter().any(|t| t.3 == sha_b && t.4 == "ci/test"));
        assert!(tasks.iter().any(|t| t.0 == first_task && t.3 == sha_a), "the task for the first commit is kept");
    }

    #[tokio::test]
    async fn a_pending_managed_intent_returns_its_reason_and_next_reconcile_time() -> Result<(), Box<dyn std::error::Error>> {
        let _sweep = GLOBAL_INTENT_SWEEP.lock().await;
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let org_slug = common::OrgSlug::new(format!("budget_{}", Uuid::new_v4().simple()))?;
        state.organizations.create_organization(org_id, None, "Budget Org", org_slug).await?;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await?;
        let repo_path = common::RepoPath::new(format!("budget-{}", Uuid::new_v4().simple()))?;
        state.metadata.create_repository(repo_id, repo_path, Some(org_id.as_uuid()), "/tmp/unused").await?;
        let task = state.agent_tasks.create(
            Uuid::new_v4(), repo_id, "budget wait", "task text", metadata::AgentTaskPriority::Normal,
            "controller", None, None, &[],
        ).await?;
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let base = format!("/repos/{repo_id}/managed-job-intents");
        let (status, created) = post_json_as(&app, Some(&controller), &base, serde_json::json!({
            "dedup_key":"budget-wait", "task_id":task.id, "profile_id":"coding", "profile_version":1
        })).await;
        assert!(status.is_success(), "{status} {created}");
        let intent_id = created.get("id").and_then(serde_json::Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
            .ok_or("reserve response has no intent id")?;
        let lease_owner = Uuid::new_v4();
        let lease_path = format!("{base}/{intent_id}/lease");
        let (status, _) = post_json_as(&app, Some(&controller), &lease_path, serde_json::json!({"lease_owner":lease_owner})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, pending) = post_json_as(&app, Some(&controller), &format!("{base}/{intent_id}"), serde_json::json!({
            "state":"pending", "last_error":"deployment token budget is unavailable (token_budget)",
            "lease_owner":lease_owner, "expected_state":"pending", "expected_run_id":null
        })).await;
        assert_eq!(status, StatusCode::OK, "{pending}");
        assert_eq!(pending.get("state").and_then(serde_json::Value::as_str), Some("pending"));
        assert!(pending.get("last_error").and_then(serde_json::Value::as_str)
            .is_some_and(|reason| reason.contains("token_budget")), "{pending}");
        let next_check = pending.get("next_reconcile_at").and_then(serde_json::Value::as_str)
            .ok_or("pending intent omitted its lease expiry")?;
        let next_check = chrono::DateTime::parse_from_rfc3339(next_check)?;
        assert!(next_check > chrono::Utc::now(), "next check must be delayed by the current lease: {next_check}");
        Ok(())
    }

    #[tokio::test]
    async fn an_unstarted_intent_follows_the_profile_of_the_current_selection() -> Result<(), Box<dyn std::error::Error>> {
        let _sweep = GLOBAL_INTENT_SWEEP.lock().await;
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let org_slug = common::OrgSlug::new(format!("repin_{}", Uuid::new_v4().simple()))?;
        state.organizations.create_organization(org_id, None, "Repin Org", org_slug).await?;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await?;
        let repo_path = common::RepoPath::new(format!("repin-{}", Uuid::new_v4().simple()))?;
        state.metadata.create_repository(repo_id, repo_path, Some(org_id.as_uuid()), "/tmp/unused").await?;
        let task = state.agent_tasks.create(
            Uuid::new_v4(), repo_id, "repin", "task text", metadata::AgentTaskPriority::Normal,
            "controller", None, None, &[],
        ).await?;
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let base = format!("/repos/{repo_id}/managed-job-intents");
        let reserve = |profile: &str, version: u32| serde_json::json!({
            "dedup_key":"repin-task", "task_id":task.id, "profile_id":profile, "profile_version":version
        });
        let (status, first) = post_json_as(&app, Some(&controller), &base, reserve("experiment-profile", 3)).await;
        assert!(status.is_success(), "{status} {first}");
        // Nothing started and no lease: the catalog moved on, the next selection names another profile.
        let (status, second) = post_json_as(&app, Some(&controller), &base, reserve("standard-profile", 67)).await;
        assert!(status.is_success(), "{status} {second}");
        assert_eq!(second["id"], first["id"], "the same intent is kept");
        assert_eq!(second["operation_key"], first["operation_key"], "its operation key is kept");
        assert_eq!(second["profile_id"], "standard-profile", "{second}");
        assert_eq!(second["profile_version"], 67, "{second}");

        // The intent sweep keeps a pending intent leased almost all the time. A live lease must not freeze the profile:
        // the next selection still re-pins it, and the lease is cleared so its old holder cannot write under the old profile.
        let intent_id = Uuid::parse_str(second["id"].as_str().ok_or("reserve response has no intent id")?)?;
        let owner = Uuid::new_v4();
        let (status, _) = post_json_as(&app, Some(&controller), &format!("{base}/{intent_id}/lease"), serde_json::json!({"lease_owner":owner})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, third) = post_json_as(&app, Some(&controller), &base, reserve("other-profile", 9)).await;
        assert!(status.is_success(), "{status} {third}");
        assert_eq!(third["id"], first["id"], "{third}");
        assert_eq!(third["profile_id"], "other-profile", "a leased unstarted intent follows the selection: {third}");
        let lease_cleared: bool = sqlx::query_scalar("SELECT lease_owner IS NULL AND lease_expires_at IS NULL FROM managed_job_intent WHERE id = $1")
            .bind(intent_id).fetch_one(&pool).await?;
        assert!(lease_cleared, "the old holder must lose its lease");
        Ok(())
    }

    #[tokio::test]
    async fn a_budget_wait_is_durable_and_becomes_due_only_at_its_retry_time() -> Result<(), Box<dyn std::error::Error>> {
        let _sweep = GLOBAL_INTENT_SWEEP.lock().await;
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let org_slug = common::OrgSlug::new(format!("budget_wait_{}", Uuid::new_v4().simple()))?;
        state.organizations.create_organization(org_id, None, "Budget Wait Org", org_slug).await?;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await?;
        let repo_path = common::RepoPath::new(format!("budget-wait-{}", Uuid::new_v4().simple()))?;
        state.metadata.create_repository(repo_id, repo_path, Some(org_id.as_uuid()), "/tmp/unused").await?;
        let task = state.agent_tasks.create(
            Uuid::new_v4(), repo_id, "budget wait", "task text", metadata::AgentTaskPriority::Normal,
            "controller", None, None, &[],
        ).await?;
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let base = format!("/repos/{repo_id}/managed-job-intents");
        let (status, created) = post_json_as(&app, Some(&controller), &base, serde_json::json!({
            "dedup_key":"budget-wait-durable", "task_id":task.id, "profile_id":"coding", "profile_version":1
        })).await;
        assert!(status.is_success(), "{status} {created}");
        let intent_id = Uuid::parse_str(created["id"].as_str().ok_or("reserve response has no intent id")?)?;
        let lease_owner = Uuid::new_v4();
        let (status, _) = post_json_as(&app, Some(&controller), &format!("{base}/{intent_id}/lease"), serde_json::json!({"lease_owner":lease_owner})).await;
        assert_eq!(status, StatusCode::OK);
        let retry_at = chrono::Utc::now() + chrono::Duration::minutes(10);
        let (status, waiting) = post_json_as(&app, Some(&controller), &format!("{base}/{intent_id}"), serde_json::json!({
            "state":"waiting_budget", "last_error":"deployment token budget is unavailable (token_budget)",
            "retry_at":retry_at, "lease_owner":lease_owner, "expected_state":"pending", "expected_run_id":null
        })).await;
        assert_eq!(status, StatusCode::OK, "{waiting}");
        assert_eq!(waiting["state"], "waiting_budget");
        assert_eq!(waiting["retry_at"].as_str().map(|value| chrono::DateTime::parse_from_rfc3339(value).is_ok()), Some(true));

        let (status, before_retry) = get_json_as(&app, Some(&controller), "/managed-job-intents/due").await;
        assert_eq!(status, StatusCode::OK, "{before_retry}");
        assert!(!before_retry.as_array().ok_or("due response is not an array")?.iter().any(|intent| intent["id"] == intent_id.to_string()));

        sqlx::query("UPDATE managed_job_intent SET budget_retry_at = now() - interval '1 second' WHERE id = $1")
            .bind(intent_id)
            .execute(&pool)
            .await?;
        let (status, due) = get_json_as(&app, Some(&controller), "/managed-job-intents/due").await;
        assert_eq!(status, StatusCode::OK, "{due}");
        assert!(due.as_array().ok_or("due response is not an array")?.iter().any(|intent| intent["id"] == intent_id.to_string()));
        Ok(())
    }

    /// REQ-ACI-020: the process definition a chain is reserved under is kept with its intent. A redelivered
    /// reservation, even one carrying a newer document, keeps the original; a task a person reopens starts
    /// a new chain, which takes the document it is then reserved with.
    #[tokio::test]
    async fn a_chain_is_pinned_to_the_process_of_its_first_reservation() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Pin Org", common::OrgSlug::new(format!("pin_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("pin-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "pinned chain", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await.unwrap();
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let uri = format!("/repos/{repo_id}/managed-job-intents");
        let process = |version: u32| serde_json::json!({"id": "weak-model-cycle", "version": version, "stages": [{"name": "locate", "kind": "platform"}]});
        let reserve = |process: serde_json::Value| {
            let (app, uri, controller) = (app.clone(), uri.clone(), controller.clone());
            async move {
                let (status, body) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"dedup_key": "pin-chain", "task_id": task.id, "profile_id": "coding", "profile_version": 1, "process": process})).await;
                assert!(status.is_success(), "{status} {body}");
                body
            }
        };

        let first = reserve(process(1)).await;
        assert_eq!((first["attempt"].as_i64(), &first["process"]), (Some(1), &process(1)));
        let redelivered = reserve(process(2)).await;
        assert_eq!((redelivered["attempt"].as_i64(), &redelivered["process"]), (Some(1), &process(1)), "a newer document must not replace the chain's pinned one");

        // A person's reopen of a blocked chain begins a new one.
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked' WHERE id = $1").bind(Uuid::parse_str(first["id"].as_str().unwrap()).unwrap()).execute(&pool).await.unwrap();
        let reopened = reserve(process(2)).await;
        assert_eq!((reopened["attempt"].as_i64(), &reopened["process"]), (Some(2), &process(2)), "a new chain takes the document it is reserved with");

        let (status, body) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"dedup_key": "pin-other", "task_id": task.id, "profile_id": "coding", "profile_version": 1, "process": "not an object"})).await;
        assert!(status.is_client_error(), "a process that is not a document is refused: {status} {body}");
    }

    /// REQ-AIP-006, task 4.3: Dev verification is about what the stand runs, not about the build that was
    /// asked for. Against a fake Jenkins: starting takes the Dev lease, records the intent and session and
    /// sends only the parameters the architecture binding allows; a second start while the lease is held
    /// waits and does not touch Jenkins; a build that succeeded but left another commit on the stand is
    /// `contaminated`, fails its check and makes a rework task; a build that reports no deployed version is
    /// `unknown`, never green; a build that left the desired commit is `succeeded` and releases the lease.
    #[derive(Clone, Default)]
    pub(super) struct FakeJenkins { builds: Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>, deployed: Arc<std::sync::Mutex<Option<String>>>, building: Arc<std::sync::Mutex<bool>>, base: Arc<std::sync::Mutex<String>> }

    async fn trigger(axum::extract::State(fake): axum::extract::State<FakeJenkins>, axum::extract::Form(form): axum::extract::Form<std::collections::HashMap<String, String>>) -> impl axum::response::IntoResponse {
        fake.builds.lock().unwrap().push(form);
        let base = fake.base.lock().unwrap().clone();
        (StatusCode::CREATED, [(axum::http::header::LOCATION, format!("{base}/queue/item/7/"))])
    }

    async fn queue(axum::extract::State(fake): axum::extract::State<FakeJenkins>) -> axum::Json<serde_json::Value> {
        let base = fake.base.lock().unwrap().clone();
        axum::Json(serde_json::json!({ "executable": { "url": format!("{base}/job/dev/42/") } }))
    }

    async fn build(axum::extract::State(fake): axum::extract::State<FakeJenkins>) -> axum::Json<serde_json::Value> {
        let actions = match fake.deployed.lock().unwrap().clone() {
            Some(sha) => serde_json::json!([{ "parameters": [{ "name": "PLATFORM_DEPLOYED_CODE_SHA", "value": sha }] }]),
            None => serde_json::json!([]),
        };
        let building = *fake.building.lock().unwrap();
            axum::Json(serde_json::json!({ "building": building, "result": if building { serde_json::Value::Null } else { serde_json::json!("SUCCESS") }, "actions": actions }))
    }

    struct DevVerifyFixture { fake: FakeJenkins, state: AppState, pool: sqlx::PgPool, repo_id: RepoId, plan_id: Uuid, alice: String, environment_id: Uuid, desired_sha: String, other_sha: String, _repo_root: tempfile::TempDir, _env: tokio::sync::MutexGuard<'static, ()> }

    /// The Jenkins address is read from the process environment, so tests that point it at their own fake take turns.
    static DEV_VERIFY_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A repository with a Dev environment whose Jenkins binding points at a fake Jenkins, the credential the
    /// binding names, and an approved execution plan.
    async fn dev_verify_fixture() -> DevVerifyFixture {
        let env_guard = DEV_VERIFY_ENV.lock().await;
        let fake = FakeJenkins::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *fake.base.lock().unwrap() = format!("http://{}", listener.local_addr().unwrap());
        let jenkins = axum::Router::new()
            .route("/job/dev/buildWithParameters", axum::routing::post(trigger))
            .route("/queue/item/7/api/json", axum::routing::get(queue))
            .route("/job/dev/42/api/json", axum::routing::get(build))
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, jenkins).await.unwrap() });
        // SAFETY: no other test reads this variable.
        unsafe { std::env::set_var("APP_JENKINS_BASE_URL", fake.base.lock().unwrap().clone()) };

        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Dev Verify Org", common::OrgSlug::new(format!("devver_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("devver-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;

        // The Dev environment, its Jenkins binding and the credential the binding names.
        let environment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO environment (id, org_id, name) VALUES ($1, $2, 'dev')").bind(environment_id).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        let binding = architecture::DeploymentBinding { adapter: "jenkins".into(), integration_ref: None, job: Some("dev".into()), secret_refs: vec!["jenkins/dev".into()], parameters: vec![architecture::DeploymentParameter { name: "image_tag".into(), parameter_type: "string".into(), required: false }], status_endpoint: None, logs_endpoint: None, result_policy: None };
        state.architecture.replace_deployment_binding(environment_id, repo_id, Some(&binding), "architecture.yaml").await.unwrap();
        let secret_id = state.secret_store.put_secret(b"jenkins-token").await.unwrap();
        sqlx::query("INSERT INTO deployment_secret_ref (id, repo_id, name, secret_id, version) VALUES ($1, $2, 'jenkins/dev', $3, 1)").bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(secret_id.as_uuid()).execute(&pool).await.unwrap();

        // An approved execution plan for a change in this repository.
        let desired_sha = "c".repeat(40);
        let other_sha = "d".repeat(40);
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'dev-verify', 'deadbeef')").bind(spec_change_id).bind(org_id.as_uuid()).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', 'agent/dev-verify', 'Proposal', 'alice', 'merged')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let plan_id: Uuid = sqlx::query_scalar("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'i', 's', 'p') RETURNING id").bind(spec_change_id).bind(proposal_mr).fetch_one(&pool).await.unwrap();
        DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id, desired_sha, other_sha, _repo_root: repo_root, _env: env_guard }
    }

    #[tokio::test]
    async fn dev_verification_is_green_only_for_the_version_the_stand_reports() {
        let DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id: _, desired_sha, other_sha, _repo_root, _env } = dev_verify_fixture().await;
        let app = build_app(state.clone());
        let start_uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications");
        let start = |parameters: serde_json::Value| { let (app, alice, uri) = (app.clone(), alice.clone(), start_uri.clone()); async move { post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "environment": "dev", "parameters": parameters })).await } };
        let status_of = |operation: String| { let (app, alice) = (app.clone(), alice.clone()); let uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{operation}"); async move { get_json_as(&app, Some(&alice), &uri).await } };
        let builds = || fake.builds.lock().unwrap().len();

        // Only what the architecture binding allows reaches Jenkins.
        let (code, body) = start(serde_json::json!({ "code_sha": desired_sha, "job": "evil" })).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "a parameter outside the binding is refused: {body}");
        let (code, body) = start(serde_json::json!({ "image_tag": "v1" })).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "the exact commit is required: {body}");
        assert_eq!(builds(), 0, "a refused request never reaches Jenkins");

        // A start takes the lease, records the session and sends the idempotency key and the fencing epoch.
        let (code, started) = start(serde_json::json!({ "code_sha": desired_sha, "image_tag": "v1" })).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{started}");
        assert_eq!((started["status"].as_str(), started["lease"]["status"].as_str()), (Some("submitted"), Some("active")));
        let operation = started["operation_id"].as_str().unwrap().to_string();
        assert_eq!(builds(), 1);
        {
            let sent = fake.builds.lock().unwrap();
            assert_eq!(sent[0].get("code_sha"), Some(&desired_sha));
            assert_eq!(sent[0].get("image_tag").map(String::as_str), Some("v1"));
            assert_eq!(sent[0].get("PLATFORM_IDEMPOTENCY_KEY"), Some(&operation));
            assert_eq!(sent[0].get("PLATFORM_FENCING_EPOCH").map(String::as_str), Some("1"));
        }
        let (session_status, desired): (String, serde_json::Value) = sqlx::query_as("SELECT status, desired_versions FROM dev_verification_session WHERE operation_id = $1").bind(&operation).fetch_one(&pool).await.unwrap();
        assert_eq!((session_status.as_str(), &desired), ("submitted", &serde_json::json!({ "code_sha": desired_sha })));

        // The build is still going and has reported no version yet: that is not a verdict. The verification keeps
        // its lease and says it is running, and the check is in progress, not a finished one without a conclusion.
        *fake.building.lock().unwrap() = true;
        let (code, going) = status_of(operation.clone()).await;
        assert_eq!((code, going["status"].as_str()), (StatusCode::OK, Some("running")), "a build that is not finished is not unknown: {going}");
        let lease_now: String = sqlx::query_scalar("SELECT status FROM environment_verification_lease WHERE id = $1").bind(started["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(lease_now, "active", "the lease is kept while the build runs");
        let (check_status, conclusion): (String, Option<String>) = sqlx::query_as("SELECT status, conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!((check_status.as_str(), conclusion), ("in_progress", None), "no verdict yet, so no finished check");
        let (session_state,): (String,) = sqlx::query_as("SELECT status FROM dev_verification_session WHERE operation_id = $1").bind(&operation).fetch_one(&pool).await.unwrap();
        assert_eq!(session_state, "running");
        *fake.building.lock().unwrap() = false;

        // The build succeeded, but the stand runs another commit: not green, a failing check, a rework task.
        *fake.deployed.lock().unwrap() = Some(other_sha.clone());
        let (code, observed) = status_of(operation.clone()).await;
        assert_eq!(code, StatusCode::OK, "{observed}");
        assert_eq!(observed["status"], "contaminated", "a successful build that left another version is not a verified stand: {observed}");
        assert_eq!(observed["actual_versions"], serde_json::json!({ "code_sha": other_sha }));
        let (conclusion,): (Option<String>,) = sqlx::query_as("SELECT conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!(conclusion.as_deref(), Some("failure"));
        let rework: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_rework_task WHERE repo_id = $1 AND source_sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!(rework, 1, "the contaminated stand makes one rework task");
        let lease_status: String = sqlx::query_scalar("SELECT status FROM environment_verification_lease WHERE id = $1").bind(started["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(lease_status, "released", "the lease is released once the verdict is in");

        // A build that cannot say what it deployed is unknown, never green.
        *fake.deployed.lock().unwrap() = None;
        let (_, second) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!(second["status"], "submitted", "the released lease lets the next start through: {second}");
        let (_, observed) = status_of(second["operation_id"].as_str().unwrap().to_string()).await;
        assert_eq!(observed["status"], "unknown", "{observed}");

        // The stand runs the desired commit: verified, the check passes.
        *fake.deployed.lock().unwrap() = Some(desired_sha.clone());
        let (_, third) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!(third["status"], "submitted", "{third}");
        let (_, observed) = status_of(third["operation_id"].as_str().unwrap().to_string()).await;
        assert_eq!(observed["status"], "succeeded", "{observed}");
        assert_eq!(observed["actual_versions"], observed["desired_versions"]);
        let (conclusion,): (Option<String>,) = sqlx::query_as("SELECT conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!(conclusion.as_deref(), Some("success"), "the verified stand turns the same check green");

        // While the lease is held, another start waits and Jenkins is not contacted.
        let sent_before = builds();
        let (_, fourth) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!(fourth["status"], "submitted", "{fourth}");
        let (code, queued) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!((code, queued["status"].as_str()), (StatusCode::ACCEPTED, Some("queued")), "{queued}");
        assert_eq!(builds(), sent_before + 1, "a queued start does not contact Jenkins");
    }

    /// evidence-producers REQ-EVP-001, task 1.1: a Dev verification that ends `succeeded` on the commit it was asked to verify
    /// leaves a `dev_verification.completed` statement about that commit, written with the verdict. A verification that ends
    /// otherwise (the stand runs another commit) leaves a statement too, but one that does not say the stand was verified;
    /// reading the finished session again adds nothing.
    #[tokio::test]
    async fn a_succeeded_dev_verification_leaves_evidence_on_the_verified_commit() {
        let DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id: _, desired_sha, other_sha, _repo_root, _env } = dev_verify_fixture().await;
        let app = build_app(state.clone());
        let start_uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications");
        let evidence_of = |predicate: &'static str| { let (pool, sha) = (pool.clone(), desired_sha.clone()); async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM evidence WHERE repo_id = $1 AND subject_kind = 'commit' AND subject_ref = $2 AND predicate_type = $3").bind(repo_id.as_uuid()).bind(sha).bind(predicate).fetch_one(&pool).await.unwrap()
        } };
        let run = |deployed: &str| { let (app, alice, uri, fake, deployed) = (app.clone(), alice.clone(), start_uri.clone(), fake.clone(), deployed.to_string()); let sha = desired_sha.clone(); async move {
            *fake.deployed.lock().unwrap() = Some(deployed);
            let (code, started) = post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "environment": "dev", "parameters": { "code_sha": sha } })).await;
            assert_eq!(code, StatusCode::ACCEPTED, "{started}");
            let operation = started["operation_id"].as_str().unwrap().to_string();
            let (code, observed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{operation}")).await;
            assert_eq!(code, StatusCode::OK, "{observed}");
            (operation, observed)
        } };

        // The stand runs another commit: the verification is contaminated. The statement says so, and does not say "verified".
        let (_, observed) = run(&other_sha).await;
        assert_eq!(observed["status"], "contaminated", "{observed}");
        assert_eq!(evidence_of("dev_verification.completed").await, 1, "a contaminated verdict is a statement too");
        let (predicate,): (serde_json::Value,) = sqlx::query_as("SELECT predicate FROM evidence WHERE repo_id = $1 AND subject_ref = $2 AND predicate_type = 'dev_verification.completed'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!((predicate["status"].as_str(), predicate["versions_match"].as_bool()), (Some("contaminated"), Some(false)), "{predicate}");

        // The stand runs the desired commit: verified. The same check the verdict already turns green is also a statement that stays.
        let (operation, observed) = run(&desired_sha).await;
        assert_eq!(observed["status"], "succeeded", "{observed}");
        assert_eq!(evidence_of("check.completed").await, 2, "control: the check path already records its verdicts (failure, then success)");
        assert_eq!(evidence_of("dev_verification.completed").await, 2, "the verified stand adds its own statement; the earlier one is not touched");
        let (predicate,): (serde_json::Value,) = sqlx::query_as("SELECT predicate FROM evidence WHERE repo_id = $1 AND subject_ref = $2 AND predicate_type = 'dev_verification.completed' ORDER BY produced_at DESC LIMIT 1").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!((predicate["status"].as_str(), predicate["versions_match"].as_bool()), (Some("succeeded"), Some(true)), "{predicate}");

        // Reading the finished session again is not a second verification.
        let (code, again) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{operation}")).await;
        assert_eq!((code, again["status"].as_str()), (StatusCode::OK, Some("succeeded")), "{again}");
        assert_eq!(evidence_of("dev_verification.completed").await, 2, "a second read adds no row");

        // A `code_sha` that is not a commit names nothing to make a statement about: the session still ends, and no row appears.
        let rows_before: i64 = sqlx::query_scalar("SELECT count(*) FROM evidence WHERE repo_id = $1 AND predicate_type = 'dev_verification.completed'").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        *fake.deployed.lock().unwrap() = Some("main".to_string());
        let (code, started) = post_json_as(&app, Some(&alice), &start_uri, serde_json::json!({ "environment": "dev", "parameters": { "code_sha": "main" } })).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{started}");
        let (code, observed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{}", started["operation_id"].as_str().unwrap())).await;
        assert_eq!((code, observed["status"].as_str()), (StatusCode::OK, Some("succeeded")), "{observed}");
        let rows_after: i64 = sqlx::query_scalar("SELECT count(*) FROM evidence WHERE repo_id = $1 AND predicate_type = 'dev_verification.completed'").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(rows_after, rows_before, "no statement about a name that is not a commit");
    }

    /// REQ-AIP-006, task 4.3: a Dev verification that had to wait is not lost. It runs when its lease is
    /// promoted, whichever way the holder let go (a verdict, an explicit release, a deadline that passed),
    /// exactly once, with the whole duration it asked for; a start that cannot run leaves a failed session and
    /// does not keep the environment.
    #[tokio::test]
    async fn a_dev_verification_that_waited_runs_when_its_lease_is_promoted() {
        let DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id, desired_sha, other_sha: _, _repo_root, _env } = dev_verify_fixture().await;
        let app = build_app(state.clone());
        let start_uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications");
        let start = |sha: String| { let (app, alice, uri) = (app.clone(), alice.clone(), start_uri.clone()); async move { post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "environment": "dev", "parameters": { "code_sha": sha } })).await } };
        let status_of = |operation: String| { let (app, alice) = (app.clone(), alice.clone()); let uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{operation}"); async move { get_json_as(&app, Some(&alice), &uri).await } };
        let builds = || fake.builds.lock().unwrap().len();
        let sha = |c: char| c.to_string().repeat(40);
        *fake.deployed.lock().unwrap() = Some(desired_sha.clone());

        // A holds the lease; B waits. Jenkins has seen only A. B has waited an hour of its half hour.
        let (_, a) = start(desired_sha.clone()).await;
        assert_eq!(a["status"], "submitted", "{a}");
        let (code, b) = start(sha('1')).await;
        assert_eq!((code, b["status"].as_str()), (StatusCode::ACCEPTED, Some("queued")), "{b}");
        assert_eq!(builds(), 1);
        let b_lease = b["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        sqlx::query("UPDATE environment_verification_lease SET queued_at = queued_at - interval '1 hour', deadline_at = deadline_at - interval '1 hour' WHERE id = $1").bind(b_lease).execute(&pool).await.unwrap();

        // A's verdict releases its lease: B is promoted and Jenkins is asked for B's commit, once.
        let (_, observed) = status_of(a["operation_id"].as_str().unwrap().to_string()).await;
        assert_eq!(observed["status"], "succeeded", "{observed}");
        assert_eq!(builds(), 2, "the waiting start ran when its lease was promoted");
        {
            let sent = fake.builds.lock().unwrap();
            assert_eq!(sent[1].get("code_sha"), Some(&sha('1')), "it ran with the parameters it waited with");
            assert_eq!(sent[1].get("PLATFORM_FENCING_EPOCH").map(String::as_str), Some("2"), "under the fencing epoch of its own lease");
        }
        let (lease_status, remaining_secs): (String, f64) = sqlx::query_as("SELECT status, extract(epoch FROM deadline_at - now())::float8 FROM environment_verification_lease WHERE id = $1").bind(b_lease).fetch_one(&pool).await.unwrap();
        assert_eq!(lease_status, "active");
        assert!(remaining_secs > 25.0 * 60.0, "the time spent waiting does not count against the lease: {remaining_secs}s left");
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM dev_verification_pending_start WHERE lease_id = $1").bind(b_lease).fetch_one(&pool).await.unwrap();
        assert_eq!(pending, 0, "a started request is not kept to be started again");
        crate::dev_verification::launch_pending(&state).await;
        crate::dev_verification::sweep(&state).await;
        assert_eq!(builds(), 2, "nothing runs twice");

        // C waits behind B; B is released explicitly: C runs.
        let (_, c) = start(sha('2')).await;
        assert_eq!(c["status"], "queued", "{c}");
        let (code, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/verification-leases/{b_lease}/release"), serde_json::json!({ "reason": "done by hand" })).await;
        assert!(code.is_success());
        assert_eq!(builds(), 3, "an explicit release runs the next waiting start");

        // D waits behind C, whose holder is gone: the deadline passes and the sweep moves the queue on.
        let (_, d) = start(sha('3')).await;
        assert_eq!(d["status"], "queued", "{d}");
        let c_lease = c["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        sqlx::query("UPDATE environment_verification_lease SET deadline_at = now() - interval '1 second' WHERE id = $1").bind(c_lease).execute(&pool).await.unwrap();
        assert_eq!(builds(), 3, "nothing happens before the sweep");
        crate::dev_verification::sweep(&state).await;
        assert_eq!(builds(), 4, "the sweep expired the lease of the holder that is gone and ran the next start");
        let c_state: String = sqlx::query_scalar("SELECT status FROM environment_verification_lease WHERE id = $1").bind(c_lease).fetch_one(&pool).await.unwrap();
        assert_eq!(c_state, "expired");

        // E and F wait behind D while the environment's binding is gone: neither can start, each leaves a
        // failed session, and the environment is free again rather than held by a start that never ran.
        let (_, e) = start(sha('4')).await;
        let (_, f) = start(sha('5')).await;
        assert_eq!((e["status"].as_str(), f["status"].as_str()), (Some("queued"), Some("queued")));
        sqlx::query("DELETE FROM environment_deployment_binding WHERE environment_id = $1").bind(environment_id).execute(&pool).await.unwrap();
        let d_lease = d["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        let (code, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/verification-leases/{d_lease}/release"), serde_json::json!({})).await;
        assert!(code.is_success());
        assert_eq!(builds(), 4, "no binding, no Jenkins");
        let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM dev_verification_session WHERE repo_id = $1 AND status = 'failed' AND lease_id = ANY($2)").bind(repo_id.as_uuid()).bind(vec![e["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap(), f["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()]).fetch_one(&pool).await.unwrap();
        assert_eq!(failed, 2, "each start that could not run says so");
        // evidence-producers REQ-EVP-001: a start that could not run is a terminal verdict too, one statement for each commit, no more.
        for commit in [sha('4'), sha('5')] {
            let rows: Vec<serde_json::Value> = sqlx::query_scalar("SELECT predicate FROM evidence WHERE repo_id = $1 AND subject_kind = 'commit' AND subject_ref = $2 AND predicate_type = 'dev_verification.completed'").bind(repo_id.as_uuid()).bind(&commit).fetch_all(&pool).await.unwrap();
            assert_eq!(rows.len(), 1, "one statement for {commit}: {rows:?}");
            assert_eq!((rows[0]["status"].as_str(), rows[0]["versions_match"].as_bool()), (Some("failed"), Some(false)), "{rows:?}");
        }
        let held: i64 = sqlx::query_scalar("SELECT count(*) FROM environment_verification_lease WHERE repo_id = $1 AND status IN ('active', 'queued')").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(held, 0, "the environment is not held by a start that never ran");
    }

    /// REQ-AIP-007 and review-work-items R2-B, task 5.3: the review loop on an agent's MR, end to end. A
    /// blocking comment makes one follow-up task and holds the merge; the agent presents its fix and the
    /// merge is still held; the actor that presented the fix cannot resolve it and an agent cannot dismiss a
    /// blocking item; the author of the issue cannot resolve it; another person can, and then the merge goes
    /// through. An actor is the subject together with the kind of token, so the person who owns the agent's
    /// grant is another actor than the agent, and two grants of one agent are the same one.
    #[tokio::test]
    async fn a_blocking_review_item_is_resolved_by_someone_other_than_the_one_who_presented_the_fix() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Review Chain Org", common::OrgSlug::new(format!("revchain_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("revchain-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), &bare_path.to_string_lossy()).await.unwrap();
        for who in ["agent-owner", "bob", "carol"] { bind_and_invalidate(&state, org_id, who, metadata::Role::Maintainer, metadata::Effect::Allow).await; }
        let checkout = tempfile::tempdir().unwrap();
        let cwd = checkout.path().to_string_lossy().into_owned();
        run_git(&["init", "-b", "main"], &cwd).await;
        run_git(&["config", "user.name", "Test"], &cwd).await;
        run_git(&["config", "user.email", "test@example.invalid"], &cwd).await;
        run_git(&["commit", "--allow-empty", "-m", "initial"], &cwd).await;
        std::fs::write(checkout.path().join("feature.txt"), "feature\n").unwrap();
        run_git(&["checkout", "-b", "agent/work"], &cwd).await;
        run_git(&["add", "."], &cwd).await;
        run_git(&["commit", "-m", "work"], &cwd).await;
        let bare_url = bare_path.to_string_lossy().into_owned();
        run_git(&["remote", "add", "origin", &bare_url], &cwd).await;
        run_git(&["push", "origin", "main:refs/heads/main", "agent/work:refs/heads/agent/work"], &cwd).await;
        let mr_id = Uuid::new_v4();
        state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/work", "Agent work", "", "agent-owner", false, None).await.unwrap();

        // Three people, and the agent: a grant of a run, owned by the same subject as the person "agent-owner".
        let (owner, bob, carol) = (authenticated_as(&pool, "agent-owner").await, authenticated_as(&pool, "bob").await, authenticated_as(&pool, "carol").await);
        let run = state.agent_runs.create(metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "agent-owner".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        let grant = auth::pat::create_agent_scoped_for_run(&pool, "agent-owner", "fix grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run.id) , mcp_connections: None}, run.id).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", grant.token)));
        let app = build_app(state.clone());
        let comments = format!("/repos/{repo_id}/merge-requests/{mr_id}/comments");
        let merge = format!("/repos/{repo_id}/merge-requests/{mr_id}/merge");
        let transition = |comment: String, who: String, state_name: &'static str, reason: Option<&'static str>| { let app = app.clone(); let uri = format!("/repos/{repo_id}/comments/{comment}/review-task/transition"); async move { post_json_as(&app, Some(&who), &uri, serde_json::json!({ "state": state_name, "reason": reason })).await } };
        let follow_ups = || { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'").bind(mr_id).fetch_one(&pool).await.unwrap() } };

        // Bob raises a blocking item (and a second one): one follow-up task, and the merge is held.
        let (code, first) = post_json_as(&app, Some(&bob), &comments, serde_json::json!({ "body": "this breaks the build", "category": "issue", "severity": "blocking" })).await;
        assert_eq!(code, StatusCode::CREATED, "{first}");
        let first_id = first["id"].as_str().unwrap().to_string();
        let (_, second) = post_json_as(&app, Some(&bob), &comments, serde_json::json!({ "body": "and this leaks a secret", "category": "issue", "severity": "blocking" })).await;
        let second_id = second["id"].as_str().unwrap().to_string();
        assert_eq!(follow_ups().await, 1, "two blocking items on one MR are one follow-up task");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success(), "an open blocking item holds the merge: {code} {held}");

        // The agent presents its fix: the item is addressed, and the merge is still held.
        let (code, addressed) = transition(first_id.clone(), agent.clone(), "addressed", None).await;
        assert_eq!(code, StatusCode::OK, "{addressed}");
        assert_eq!(addressed["review_state"], "addressed");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success(), "a presented fix is not an accepted one: {code} {held}");

        // Neither the one who presented it, nor the one who raised it, accepts it; the agent cannot dismiss.
        let (code, body) = transition(first_id.clone(), agent.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "the agent that presented the fix cannot resolve it: {body}");
        let (code, body) = transition(first_id.clone(), agent.clone(), "dismissed", Some("not a problem")).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "an agent cannot dismiss a blocking item: {body}");
        let (code, body) = transition(first_id.clone(), bob.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "the author of the issue cannot accept it: {body}");

        // Carol resolves the first. The second is still open, so the merge is still held.
        let (code, resolved) = transition(first_id.clone(), carol.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::OK, "{resolved}");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success(), "the second item still holds the merge: {code} {held}");

        // The second: the agent presents it; the person who owns the agent's grant is another actor and accepts it.
        assert_eq!(transition(second_id.clone(), agent.clone(), "addressed", None).await.0, StatusCode::OK);

        // The agent closes the follow-up task. A finished task does not accept the fix: the second item
        // is still presented, not resolved, and still holds the merge, for its own reason.
        let task_id: Uuid = sqlx::query_scalar("SELECT id FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'").bind(mr_id).fetch_one(&pool).await.unwrap();
        let (code, body) = post_json_as(&app, Some(&agent), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
        assert!(code.is_success(), "{code} {body}");
        let (code, body) = post_json_as(&app, Some(&agent), &format!("/repos/{repo_id}/tasks/{task_id}/complete"), serde_json::json!({})).await;
        assert!(code.is_success(), "{code} {body}");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success() && held.to_string().contains(&second_id), "the finished task does not release a presented, unresolved item: {code} {held}");
        let (code, body) = transition(second_id.clone(), owner.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::OK, "the person who owns the grant is not the agent: {body}");

        // What happened is on the record, with who did it.
        let (code, history) = get_json_as(&app, Some(&carol), &format!("/repos/{repo_id}/comments/{first_id}/review-task/history")).await;
        assert_eq!(code, StatusCode::OK, "{history}");
        let steps: Vec<(String, String)> = history.as_array().unwrap().iter().map(|h| (h["to_state"].as_str().unwrap().to_string(), h["actor_kind"].as_str().unwrap_or("").to_string())).collect();
        assert!(steps.contains(&("addressed".to_string(), "agent".to_string())) && steps.contains(&("resolved".to_string(), "human".to_string())), "{steps:?}");
        assert!(!steps.iter().any(|(to, _)| to == "dismissed"), "the refused dismissal left no step: {steps:?}");

        let (code, merged) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert_eq!(code, StatusCode::OK, "with every blocking item resolved by someone else the merge goes through: {merged}");
        assert_eq!(follow_ups().await, 1, "the loop made no further follow-up tasks");
    }

    /// REQ-AIP-008, task 6.1: the change view keeps changes apart by identity and not by title, adds up the
    /// usage of every attempt and leaves it unknown when an attempt has no figure, and names each blocker with
    /// who waits and what comes next. Two changes of one repository are built from objects that carry the same
    /// titles on purpose.
    #[tokio::test]
    async fn the_change_view_keeps_changes_apart_sums_attempts_and_names_each_blocker() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Change View Org", common::OrgSlug::new(format!("chview_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("chview-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();

        struct Seeded { change: Uuid, task_open: Uuid, mr: Uuid, run_parent: Uuid, run_child: Uuid, check: Uuid, comment: Uuid, session: Uuid }
        // Every title below is the same for both changes.
        let seed = |slug: &'static str, parent_cost: Option<i64>, child_cost: Option<i64>| { let (pool, org, repo) = (pool.clone(), org_id.as_uuid(), repo_id.as_uuid()); async move {
            let spec_change = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, 'deadbeef')").bind(spec_change).bind(org).bind(repo).bind(slug).execute(&pool).await.unwrap();
            let change = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')").bind(change).bind(spec_change).bind(repo).execute(&pool).await.unwrap();
            let (task_open, task_done) = (Uuid::new_v4(), Uuid::new_v4());
            for (id, status) in [(task_open, "open"), (task_done, "done")] {
                sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'Implementation', 'alice', $3, $4)").bind(id).bind(repo).bind(status).bind(change).execute(&pool).await.unwrap();
            }
            let mr = Uuid::new_v4();
            let branch = format!("agent/{slug}");
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject) VALUES ($1, $2, $2, 'main', $3, 'Implementation', 'alice')").bind(mr).bind(repo).bind(&branch).execute(&pool).await.unwrap();
            sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(task_done).bind(mr).execute(&pool).await.unwrap();
            let sha = if slug == "view-a" { "a".repeat(40) } else { "b".repeat(40) };
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'alice', 'agent', 'propose_file_change', $2, $3, $4, $5)").bind(repo).bind(&branch).bind(change).bind(task_done).bind(&sha).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'alice', 'agent', 'open_merge_request', $2, $3, $4, $5)").bind(repo).bind(mr.to_string()).bind(change).bind(task_done).bind(mr).execute(&pool).await.unwrap();
            let check = Uuid::new_v4();
            sqlx::query("INSERT INTO mr_status_check (id, repo_id, sha, context, status, conclusion, target_url) VALUES ($1, $2, $3, 'ci/test', 'completed', 'failure', 'http://jenkins.example/job/ci-test/7/')").bind(check).bind(repo).bind(&sha).execute(&pool).await.unwrap();
            let comment = Uuid::new_v4();
            sqlx::query("INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, mr_id, category, severity, review_state) VALUES ($1, $2, NULL, 'bob', 'Review', $3, 'issue', 'blocking', 'open')").bind(comment).bind(repo).bind(mr).execute(&pool).await.unwrap();
            // An attempt and the attempt that recovered it after the Pod was lost.
            let (run_parent, run_child) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, input_tokens, output_tokens, reported_cost_micros) VALUES ($1, $2, $3, $4, 'alice', 'agent', 'claude', 'failed', 100, 10, $5)").bind(run_parent).bind(repo).bind(task_done).bind(change).bind(parent_cost).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, status, input_tokens, output_tokens, reported_cost_micros) VALUES ($1, $2, $3, $4, $5, 'alice', 'agent', 'claude', 'completed', 50, 5, $6)").bind(run_child).bind(repo).bind(task_done).bind(change).bind(run_parent).bind(child_cost).execute(&pool).await.unwrap();
            // A Dev verification that left another version on the stand.
            let proposal_mr = Uuid::new_v4();
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', $3, 'Proposal', 'alice', 'merged')").bind(proposal_mr).bind(repo).bind(format!("agent/{slug}-proposal")).execute(&pool).await.unwrap();
            let plan = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_execution_plan (id, spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, $3, 'i', 's', 'p')").bind(plan).bind(spec_change).bind(proposal_mr).execute(&pool).await.unwrap();
            let lease = Uuid::new_v4();
            sqlx::query("INSERT INTO environment_verification_lease (id, repo_id, scope_key, holder_change, fencing_epoch, status, deadline_at) VALUES ($1, $2, $3, 'x', 1, 'released', now() + interval '1 hour')").bind(lease).bind(repo).bind(format!("scope-{slug}")).execute(&pool).await.unwrap();
            let session = Uuid::new_v4();
            sqlx::query("INSERT INTO dev_verification_session (id, execution_plan_id, repo_id, environment, lease_id, operation_id, desired_parameters, desired_versions, actual_versions, status, evidence) VALUES ($1, $2, $3, 'dev', $4, $5, '{}'::jsonb, $6, $7, 'contaminated', '{\"status_url\": \"http://jenkins.example/job/dev-deploy/9/\", \"logs_url\": \"http://jenkins.example/job/dev-deploy/9/console\"}'::jsonb)").bind(session).bind(plan).bind(repo).bind(lease).bind(format!("op-{slug}")).bind(serde_json::json!({ "code_sha": sha })).bind(serde_json::json!({ "code_sha": "9".repeat(40) })).execute(&pool).await.unwrap();
            Seeded { change, task_open, mr, run_parent, run_child, check, comment, session }
        } };
        let a = seed("view-a", Some(300), Some(200)).await;
        let b = seed("view-b", Some(7000), None).await;
        let app = build_app(state.clone());
        let view_of = |change: Uuid| { let (app, alice) = (app.clone(), alice.clone()); async move { get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/changes/{change}/view")).await } };
        let ids = |view: &serde_json::Value, key: &str| -> Vec<String> { view[key].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap().to_string()).collect() };

        let (code, view_a) = view_of(a.change).await;
        assert_eq!(code, StatusCode::OK, "{view_a}");
        let (_, view_b) = view_of(b.change).await;

        // Same titles, still two changes: nothing of B is in A's view and the other way round.
        assert_eq!(ids(&view_a, "runs").iter().collect::<std::collections::BTreeSet<_>>(), [a.run_parent.to_string(), a.run_child.to_string()].iter().collect(), "A shows its own two attempts");
        assert_eq!(ids(&view_b, "runs").len(), 2);
        assert!(!ids(&view_a, "runs").contains(&b.run_parent.to_string()) && !ids(&view_b, "runs").contains(&a.run_parent.to_string()));
        assert_eq!(ids(&view_a, "merge_requests"), vec![a.mr.to_string()]);
        assert_eq!(ids(&view_b, "merge_requests"), vec![b.mr.to_string()]);
        assert_eq!(ids(&view_a, "checks"), vec![a.check.to_string()]);
        assert_eq!(ids(&view_a, "tasks").len(), 2, "two tasks of A, not four");
        assert_eq!(ids(&view_a, "dev_evidence"), vec![a.session.to_string()]);
        assert_eq!(view_a["runs"].as_array().unwrap().iter().find(|r| r["id"] == a.run_child.to_string()).unwrap()["parent_run_id"], a.run_parent.to_string(), "the recovered attempt names the one it recovered");

        // The usage of every attempt is added up; an attempt with no cost makes the cost unknown, not smaller.
        assert_eq!((view_a["usage"]["attempts"].as_i64(), view_a["usage"]["input_tokens"].as_i64(), view_a["usage"]["output_tokens"].as_i64(), view_a["usage"]["reported_cost_micros"].as_i64()), (Some(2), Some(150), Some(15), Some(500)), "both attempts of A are in the sum: {}", view_a["usage"]);
        assert_eq!(view_a["usage"]["cost_reported"], true);
        assert!(view_b["usage"]["reported_cost_micros"].is_null() && view_b["usage"]["cost_reported"] == false, "an attempt without a cost leaves the cost unknown, never 7000: {}", view_b["usage"]);
        assert_eq!(view_b["usage"]["input_tokens"].as_i64(), Some(150), "what is known is still reported");

        // The link to the job: a check carries its target, and a Dev session carries the build and its log, so a person
        // can go from the change to the Jenkins job that ran.
        let check_of_a = view_a["checks"].as_array().unwrap().iter().find(|c| c["id"] == a.check.to_string()).unwrap();
        assert_eq!(check_of_a["target_url"], "http://jenkins.example/job/ci-test/7/", "{check_of_a}");
        let session_of_a = view_a["dev_evidence"].as_array().unwrap().iter().find(|d| d["id"] == a.session.to_string()).unwrap();
        assert_eq!((session_of_a["evidence"]["status_url"].as_str(), session_of_a["evidence"]["logs_url"].as_str()), (Some("http://jenkins.example/job/dev-deploy/9/"), Some("http://jenkins.example/job/dev-deploy/9/console")), "{session_of_a}");

        // Every blocker names its object by id, who waits, and what comes next.
        let blockers = view_a["blockers"].as_array().unwrap();
        let find = |kind: &str, id: Uuid| blockers.iter().find(|b| b["kind"] == kind && b["id"] == id.to_string()).unwrap_or_else(|| panic!("no {kind} blocker {id}: {blockers:?}")).clone();
        let task = find("task", a.task_open);
        let review = find("review", a.comment);
        let check = find("check", a.check);
        let dev = find("dev_verification", a.session);
        for (blocker, waits, next) in [(&task, "agent", "claim"), (&review, "agent", "fix"), (&check, "agent", "fix"), (&dev, "person", "stand")] {
            assert_eq!(blocker["waiting_on"], waits, "{blocker}");
            assert!(blocker["next_action"].as_str().is_some_and(|text| text.to_lowercase().contains(next)), "{blocker}");
        }
        assert!(dev["reason"].as_str().unwrap().contains(&"9".repeat(40)) && dev["reason"].as_str().unwrap().contains("code_sha"), "the Dev blocker names the component and both versions: {dev}");
        assert!(!blockers.iter().any(|blocker| blocker["id"] == b.comment.to_string() || blocker["id"] == b.check.to_string() || blocker["id"] == b.session.to_string() || blocker["id"] == b.task_open.to_string()), "no blocker of B in the view of A");

        // The repository's limit stopped the rework tasks of the failing check: that is for a person, and says which check.
        let (_, without_stop) = view_of(a.change).await;
        assert!(!without_stop["blockers"].as_array().unwrap().iter().any(|blocker| blocker["kind"] == "rework_limit"), "no stop, no such blocker");
        sqlx::query("INSERT INTO agent_rework_stop (repo_id, context, source_sha, consecutive) VALUES ($1, 'ci/test', $2, 3)").bind(repo_id.as_uuid()).bind("a".repeat(40)).execute(&pool).await.unwrap();
        let (_, view_a) = view_of(a.change).await;
        let stop = view_a["blockers"].as_array().unwrap().iter().find(|b| b["kind"] == "rework_limit").unwrap_or_else(|| panic!("no rework_limit blocker: {}", view_a["blockers"])).clone();
        assert_eq!((stop["id"].as_str(), stop["waiting_on"].as_str()), (Some("ci/test"), Some("person")), "{stop}");

        // A presented fix waits for a person; a change of another repository is not found.
        sqlx::query("UPDATE commit_comment SET review_state = 'addressed' WHERE id = $1").bind(a.comment).execute(&pool).await.unwrap();
        let (_, view_a) = view_of(a.change).await;
        let review = view_a["blockers"].as_array().unwrap().iter().find(|b| b["kind"] == "review").unwrap().clone();
        assert_eq!(review["waiting_on"], "person", "{review}");
        let other_repo = RepoId::generate();
        state.git_backend.create_repo(other_repo).await.unwrap();
        state.metadata.create_repository(other_repo, common::RepoPath::new(format!("chview-other-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let (code, _) = get_json_as(&app, Some(&alice), &format!("/repos/{other_repo}/changes/{}/view", a.change)).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "a change is read only through its own repository");
    }

    /// REQ-AIP-006, task 4.4, decided with the user: a failed check makes a rework task on every path that
    /// records one (here the repository itself, as the MCP validation and the Dev verification do), and a
    /// repository bounds how many a check context may breed in a row; the platform stops, says so, and a
    /// green result starts the count again.
    #[tokio::test]
    async fn a_failed_check_makes_rework_on_every_path_and_stops_at_the_repository_limit() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Rework Limit Org", common::OrgSlug::new(format!("rwlimit_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("rwlimit-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "owner", metadata::Role::Owner, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        let owner = authenticated_as(&pool, "owner").await;
        let dev = authenticated_as(&pool, "dev").await;
        let app = build_app(state.clone());
        let limit_uri = format!("/repos/{repo_id}/rework-limit");
        let sha = |c: char| common::Oid::new(c.to_string().repeat(40)).unwrap();
        let record = |context: &'static str, at: common::Oid, conclusion: metadata::CheckConclusion| { let state = state.clone(); async move {
            state.check_runs.upsert_check_run(repo_id, &at, context, metadata::CheckStatus::Completed, Some(conclusion), serde_json::json!({ "summary": "x" }), None, &[]).await.unwrap()
        } };
        let tasks_of = |context: &'static str| { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_rework_task WHERE repo_id = $1 AND context = $2").bind(repo_id.as_uuid()).bind(context).fetch_one(&pool).await.unwrap() } };

        // The setting: a default, bounds, and a person with admin standing to change it.
        let (code, limit) = get_json_as(&app, Some(&dev), &limit_uri).await;
        assert_eq!((code, limit["max_consecutive"].as_i64(), limit["is_default"].as_bool()), (StatusCode::OK, Some(3), Some(true)), "{limit}");
        assert_eq!(put_json_as(&app, Some(&owner), &limit_uri, serde_json::json!({ "max_consecutive": 0 })).await.0, StatusCode::BAD_REQUEST, "a limit of none is refused");
        assert_eq!(put_json_as(&app, Some(&dev), &limit_uri, serde_json::json!({ "max_consecutive": 5 })).await.0, StatusCode::FORBIDDEN, "a developer reads the limit and cannot change it");
        let (code, limit) = put_json_as(&app, Some(&owner), &limit_uri, serde_json::json!({ "max_consecutive": 2 })).await;
        assert_eq!((code, limit["max_consecutive"].as_i64(), limit["is_default"].as_bool()), (StatusCode::OK, Some(2), Some(false)), "{limit}");

        // A failure recorded straight on the repository, as the validation tool and the Dev verification do, has a task.
        record("ci/test", sha('1'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 1, "a failed check makes a rework task whatever path recorded it");
        record("ci/test", sha('1'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 1, "the same failure again is not a new one and is not counted twice");

        // The second failure in a row is the last the limit of two allows; the third is stopped and said so.
        record("ci/test", sha('2'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 2);
        record("ci/test", sha('3'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 2, "no task past the repository's limit");
        record("ci/lint", sha('3'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/lint").await, 1, "another context has its own count");
        let (_, limit) = get_json_as(&app, Some(&dev), &limit_uri).await;
        assert_eq!(limit["stopped_contexts"].as_array().unwrap().iter().map(|s| (s["context"].as_str().unwrap(), s["consecutive"].as_i64().unwrap())).collect::<Vec<_>>(), vec![("ci/test", 2)], "{limit}");

        // A green result ends the run of failures: the stop goes and the count starts again.
        record("ci/test", sha('4'), metadata::CheckConclusion::Success).await;
        let (_, limit) = get_json_as(&app, Some(&dev), &limit_uri).await;
        assert!(limit["stopped_contexts"].as_array().unwrap().is_empty(), "{limit}");
        record("ci/test", sha('5'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 3, "after a green result a new failure makes a task again");

        // Clearing the setting is back to the default.
        let (code, limit) = delete_as(&app, Some(&owner), &limit_uri).await;
        assert_eq!((code, limit["max_consecutive"].as_i64(), limit["is_default"].as_bool()), (StatusCode::OK, Some(3), Some(true)), "{limit}");
    }

    /// Ops task `269cb889`, decided with the user (variant 1): a green result of a check context closes the rework tasks of that context
    /// nobody has taken up, with the reason in the task and the event in its history. A task an agent works on, another context and another
    /// repository are not touched, and the same green result again changes nothing.
    #[tokio::test]
    async fn a_green_check_closes_the_open_rework_tasks_of_its_context_only() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Rework Close Org", common::OrgSlug::new(format!("rwclose_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let mut repos = Vec::new();
        for label in ["main", "other"] {
            let repo_id = RepoId::generate();
            state.git_backend.create_repo(repo_id).await.unwrap();
            state.metadata.create_repository(repo_id, common::RepoPath::new(format!("rwclose-{label}-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
            repos.push(repo_id);
        }
        let (repo_id, other_repo) = (repos[0], repos[1]);
        let sha = |c: char| common::Oid::new(c.to_string().repeat(40)).unwrap();
        let record = |repo: RepoId, context: &'static str, at: common::Oid, conclusion: metadata::CheckConclusion| { let state = state.clone(); async move {
            state.check_runs.upsert_check_run(repo, &at, context, metadata::CheckStatus::Completed, Some(conclusion), serde_json::json!({ "summary": "x" }), None, &[]).await.unwrap()
        } };
        let status_of = |repo: RepoId, context: &'static str| { let pool = pool.clone(); async move {
            sqlx::query_as::<_, (Uuid, String, String)>("SELECT t.id, t.status, t.description FROM agent_rework_task r JOIN agent_task t ON t.id = r.task_id WHERE r.repo_id = $1 AND r.context = $2 ORDER BY r.created_at")
                .bind(repo.as_uuid()).bind(context).fetch_all(&pool).await.unwrap()
        } };

        record(repo_id, "ci/test", sha('1'), metadata::CheckConclusion::Failure).await;
        record(repo_id, "ci/test", sha('2'), metadata::CheckConclusion::Failure).await;
        record(repo_id, "ci/lint", sha('2'), metadata::CheckConclusion::Failure).await;
        record(other_repo, "ci/test", sha('2'), metadata::CheckConclusion::Failure).await;
        let tests = status_of(repo_id, "ci/test").await;
        assert_eq!(tests.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), vec!["open", "open"]);
        // An agent has taken up the second task of the context.
        sqlx::query("UPDATE agent_task SET status = 'in_progress', claimed_by = 'agent', claimed_at = now() WHERE id = $1").bind(tests[1].0).execute(&pool).await.unwrap();

        // Another context's green result and a green result of the same context in another repository close nothing here.
        record(repo_id, "ci/other", sha('3'), metadata::CheckConclusion::Success).await;
        record(other_repo, "ci/lint", sha('3'), metadata::CheckConclusion::Success).await;
        assert_eq!(status_of(repo_id, "ci/test").await.iter().map(|t| t.1.clone()).collect::<Vec<_>>(), vec!["open", "in_progress"]);

        record(repo_id, "ci/test", sha('3'), metadata::CheckConclusion::Success).await;
        let tests = status_of(repo_id, "ci/test").await;
        assert_eq!(tests.iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), vec!["done", "in_progress"], "the open task is closed, the one in work is left to its claimant");
        assert!(tests[0].2.contains("superseded by green check") && tests[0].2.contains("ci/test"), "the reason is written in the task: {}", tests[0].2);
        let completed: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task_event WHERE task_id = $1 AND kind = 'completed'").bind(tests[0].0).fetch_one(&pool).await.unwrap();
        assert_eq!(completed, 1, "the history of the task says it was completed");
        assert_eq!(status_of(repo_id, "ci/lint").await[0].1, "open", "another context keeps its task");
        assert_eq!(status_of(other_repo, "ci/test").await[0].1, "open", "another repository keeps its task");

        // The same green result delivered again changes nothing, and the reason is not written twice.
        record(repo_id, "ci/test", sha('3'), metadata::CheckConclusion::Success).await;
        let again = status_of(repo_id, "ci/test").await;
        assert_eq!(again[0].2, tests[0].2);
        assert_eq!(again[1].1, "in_progress");
    }

    /// Opt-in, against a real Jenkins (mvp-ai-programming-path 4.3, live part). The fake Jenkins of the other tests says
    /// what the adapter expects; this asks a real one. Needs the job of `demo/jenkins/dev-deploy-live.xml`:
    /// `PLATFORM_REAL_JENKINS_URL=http://127.0.0.1:8090 PLATFORM_REAL_JENKINS_POD=<pod> cargo test -p server --bin server
    /// -- --ignored a_real_jenkins`. The stand is a file in the Jenkins home, and the test leaves a stand that runs another
    /// version by writing an override file into the pod with kubectl.
    #[tokio::test]
    #[ignore = "needs a real Jenkins with the dev-deploy-live job (PLATFORM_REAL_JENKINS_URL, PLATFORM_REAL_JENKINS_POD)"]
    async fn a_real_jenkins_reports_the_deployed_version_through_the_adapter_and_a_stand_that_took_another_is_contaminated() {
        use adapter_contracts::{verify_deployed_versions, DeploymentAdapter, DeploymentOperationRef, DeploymentRequest, DeploymentState, DeploymentVerification, VersionDifference};
        let (Ok(base_url), Ok(pod)) = (std::env::var("PLATFORM_REAL_JENKINS_URL"), std::env::var("PLATFORM_REAL_JENKINS_POD")) else { panic!("set PLATFORM_REAL_JENKINS_URL and PLATFORM_REAL_JENKINS_POD") };
        let stand = |script: &str| { let status = std::process::Command::new("kubectl").args(["--context", "fedora", "-n", "platform-dev", "exec", &pod, "-c", "jenkins", "--", "sh", "-c", script]).status().unwrap(); assert!(status.success(), "kubectl exec {script}"); };
        stand("rm -f /var/jenkins_home/dev-stand/override");

        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Real Jenkins Org", common::OrgSlug::new(format!("realjk_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("realjk-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let secret_id = state.secret_store.put_secret(b"not-checked-by-a-jenkins-without-security").await.unwrap();
        sqlx::query("INSERT INTO deployment_secret_ref (id, repo_id, name, secret_id, version) VALUES ($1, $2, 'jenkins/dev', $3, 1)").bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(secret_id.as_uuid()).execute(&pool).await.unwrap();
        let adapter = crate::jenkins_adapter::JenkinsAdapter::new(reqwest::Client::new(), base_url, "dev-deploy-live".into(), "jenkins".into(), state.secret_store.clone(), pool.clone(), repo_id, "jenkins/dev".into()).unwrap();
        let wait = |reference: DeploymentOperationRef| { let adapter = &adapter; async move {
            for _ in 0..60 {
                let observed = adapter.status(&reference).await.unwrap();
                if !matches!(observed.state, DeploymentState::Queued | DeploymentState::Running) { return observed; }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            panic!("the build did not finish in a minute");
        } };
        let request = |key: &str, epoch: i64, sha: &str| DeploymentRequest { operation_id: key.to_string(), idempotency_key: key.to_string(), scope: "dev".into(), fencing_epoch: epoch, parameters: std::collections::BTreeMap::from([("code_sha".to_string(), sha.to_string())]), callback_url: None };
        let desired = |sha: &str| std::collections::BTreeMap::from([("code_sha".to_string(), sha.to_string())]);
        let (sha_ok, sha_other, sha_stuck) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
        let key_ok = format!("real-ok-{}", Uuid::new_v4().simple());

        // A stand that takes the asked version: the queue answers, the build finishes, the version found is the one asked.
        let queued = adapter.trigger(request(&key_ok, 7, &sha_ok)).await.unwrap();
        assert_eq!(queued.state, DeploymentState::Queued, "{queued:?}");
        assert!(queued.reference.external_id.contains("/queue/item/"), "a real Jenkins answers with the queue item: {queued:?}");
        let finished = wait(queued.reference.clone()).await;
        assert_eq!(finished.state, DeploymentState::Succeeded, "{finished:?}");
        assert_eq!(finished.deployed_versions, desired(&sha_ok), "the build reports what it found on the stand, the empty declared parameter is not a version: {finished:?}");
        assert_eq!(verify_deployed_versions(&desired(&sha_ok), Some(&finished.deployed_versions)), DeploymentVerification::Matched);
        // The same build is found again by the key the platform sent, and says the same.
        let by_key = adapter.status_by_idempotency_key(&key_ok).await.unwrap();
        assert_eq!((by_key.state, by_key.deployed_versions), (DeploymentState::Succeeded, desired(&sha_ok)), "the key and the fencing epoch reach the real build as parameters");

        // A stand that keeps another version: the build still succeeds, and the verdict is contaminated, not green.
        stand(&format!("mkdir -p /var/jenkins_home/dev-stand && printf '%s' {sha_stuck} > /var/jenkins_home/dev-stand/override"));
        let queued = adapter.trigger(request(&format!("real-stuck-{}", Uuid::new_v4().simple()), 8, &sha_other)).await.unwrap();
        let finished = wait(queued.reference).await;
        stand("rm -f /var/jenkins_home/dev-stand/override");
        assert_eq!(finished.state, DeploymentState::Succeeded, "a green build of the asked version: {finished:?}");
        assert_eq!(finished.deployed_versions, desired(&sha_stuck), "{finished:?}");
        match verify_deployed_versions(&desired(&sha_other), Some(&finished.deployed_versions)) {
            DeploymentVerification::Contaminated { differences } => assert_eq!(differences.get("code_sha"), Some(&VersionDifference::Mismatch { desired: sha_other.clone(), actual: sha_stuck.clone() }), "{differences:?}"),
            other => panic!("the stand runs another version, so the stand is not verified: {other:?}"),
        }
    }
