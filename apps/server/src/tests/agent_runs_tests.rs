use super::*;

#[tokio::test]
async fn pslc_dispatch_links_one_run_and_denies_adapter_write() {
    let root = tempfile::tempdir().unwrap();
    let state = authz_test_state(root.path(), "http://127.0.0.1:0".into()).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    let key = format!("pslc_{}", Uuid::new_v4().simple());
    state.organizations.create_organization(org, None, "PSLC", common::OrgSlug::new(key.clone()).unwrap()).await.unwrap();
    let repo = create_repo_in_org(&state, org, &key).await;
    bind_and_invalidate(&state, org, &key, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let authorization = authenticated_as(&pool, &key).await;
    let deployment = Uuid::new_v4();
    let identity = Uuid::new_v4();
    for (id, kind, slug, body) in [
        (Uuid::new_v4(), "provider", "pslc-provider", serde_json::json!({"enabled":true,"secret_ref":{"store":"kubernetes","name":"pslc-key"}})),
        (deployment, "deployment", "pslc-deployment", serde_json::json!({"enabled":true,"gateway_mode":"enforce","provider":"pslc-provider","model_id":"pslc-model","max_output_tokens":10})),
        (Uuid::new_v4(), "profile", "pslc-profile", serde_json::json!({"ready":true,"allowed_tools":["find_code_references","propose_file_change"],"agent_identity_id":identity})),
        (Uuid::new_v4(), "runtime", "pslc-runtime", serde_json::json!({"enabled":true,"profile_id":"pslc-profile","deployment":"pslc-deployment"})),
    ] {
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, $3, $4, 1, 'test')")
            .bind(id).bind(org.as_uuid()).bind(kind).bind(slug).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'test')")
            .bind(id).bind(body).execute(&pool).await.unwrap();
    }
    let source = Uuid::new_v4();
    pslc_reference::register_source(&pool, source, org.as_uuid(), "pager", "test-token", true).await.unwrap();
    let item = Uuid::new_v4();
    sqlx::query("INSERT INTO pslc_intake_item (id, organization_id, source_id, external_event_id, body_hash, body) VALUES ($1, $2, $3, 'event', decode(repeat('01', 32), 'hex'), '{}')")
        .bind(item).bind(org.as_uuid()).bind(source).execute(&pool).await.unwrap();
    pslc_reference::set_environment_access(&pool, &key, true, 3600).await.unwrap();
    pslc_reference::set_demo_stand(&pool, &key, &key, "lkk", "show", "build", true).await.unwrap();
    pslc_reference::publish_regulation(&pool, pslc_reference::NewRegulation {
        regulation_key: key.clone(), service: "lkk".into(), owner: key.clone(), environment: key.clone(),
        context_snapshot: "snapshot".into(), success_criteria: serde_json::json!({}),
        limits: serde_json::json!({"attempts":2,"model_tokens":100,"profile_pin":"pslc-profile@1","deployment_pin":format!("{deployment}@1")}),
        steps: vec![pslc_reference::WorkflowStep { name: "prepare".into(), depends_on: vec![] }],
    }).await.unwrap();
    let started = pslc_reference::start_instance(&pool, pslc_reference::StartInstance {
        request_id: item, regulation_key: key.clone(), execution_project_id: repo.as_uuid(), context_ttl_seconds: 3600,
    }).await.unwrap();
    sqlx::query(
        "INSERT INTO pslc_work_item (id, organization_id, source_id, source_name, external_event_id, schema_version, event_class,
          occurred_at, environment, object_id, stand_id, show_id, build_id, mode, provenance, source_refs, origin_ref, status, workflow_instance_id)
         VALUES ($1, $2, $3, 'pager', 'event', 'pslc.event.v1', 'configuration_failure', '2026-12-23', $4, 'lkk', $4,
                 'show', 'build', 'live', '{}', '[]', 'source', 'bound', $5)",
    ).bind(item).bind(org.as_uuid()).bind(source).bind(&key).bind(started.instance.id).execute(&pool).await.unwrap();
    let app = build_app(state.clone());
    let attempt = started.attempt_id;
    for poll in 0..2 {
        let response = app.clone().oneshot(Request::builder().uri("/managed-job-intents/undispatched-tasks")
            .header("authorization", &authorization).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        if poll == 0 {
            sqlx::query("UPDATE agent_task SET updated_at = now() - interval '1 hour' WHERE id=$1")
                .bind(attempt).execute(&pool).await.unwrap();
        } else {
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let offered: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
            assert!(offered.iter().any(|row| row["task_id"] == serde_json::json!(attempt)));
        }
    }
    let task = state.agent_tasks.get(attempt).await.unwrap();
    assert_eq!(task.repo_id, repo);
    let run_route = format!("/repos/{repo}/agent-runs");
    let payload = serde_json::json!({
        "harness":"managed","agent_task_id":attempt,"repository_change_id":task.repository_change_id,
        "profile_id":"pslc-profile","profile_version":1,"deployment_id":deployment,"deployment_version":1,
        "model_secret_store":"kubernetes","model_secret_name":"pslc-key"
    });
    let credential = "controller-proof-for-pslc-test-credential";
    let previous = std::env::var_os("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL");
    unsafe { std::env::set_var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL", credential); }
    let response = app.clone().oneshot(Request::builder().method("POST").uri(&run_route)
        .header("authorization", &authorization).header("content-type", "application/json")
        .header("x-managed-agent-controller-credential", credential).body(Body::from(payload.to_string())).unwrap()).await.unwrap();
    unsafe {
        if let Some(previous) = previous { std::env::set_var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL", previous); }
        else { std::env::remove_var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL"); }
    }
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&bytes));
    let run: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let run_id: Uuid = serde_json::from_value(run["id"].clone()).unwrap();
    let linked: Uuid = sqlx::query_scalar("SELECT agent_run_id FROM pslc_workflow_attempt WHERE id=$1")
        .bind(attempt).fetch_one(&pool).await.unwrap();
    assert_eq!(linked, run_id);
    let token = run["grant_token"].as_str().unwrap();
    let grant = format!("Bearer {token}");
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let plan = Uuid::new_v4();
    let (status, _) = post_json_as(&app, Some(&basic), &format!("/repos/{repo}/execution-plans/{plan}/dev-verifications"),
        serde_json::json!({"environment":key,"parameters":{"code_sha":"demo"},"run_id":run_id})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let denied: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_provenance WHERE agent_run_id=$1 AND action='pslc_rest_access' AND outcome LIKE 'error: %'")
        .bind(run_id).fetch_one(&pool).await.unwrap();
    assert_eq!(denied, 1);
    let dispatched: i64 = sqlx::query_scalar("SELECT count(*) FROM dev_verification_pending_start WHERE repo_id=$1")
        .bind(repo.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(dispatched, 0);
    let session = mcp_initialize(&app).await;
    let answer = |text: &str| serde_json::json!({"repo_id":repo.as_uuid(),"agent_run_id":run_id,"answer":text,"grounded":true});
    let rejected = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", answer("apply=4")).await;
    assert!(rejected.get("error").is_some() || rejected["result"]["isError"] == true, "{rejected}");
    let prepared = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", answer("value=4")).await;
    assert!(prepared.get("error").is_none() && prepared["result"]["isError"] != true, "{prepared}");
    let value: i64 = sqlx::query_scalar("SELECT proposed_value FROM pslc_workflow_attempt WHERE id=$1")
        .bind(attempt).fetch_one(&pool).await.unwrap();
    assert_eq!(value, 4);
}

    /// A separate controller credential authenticates the profile-to-identity binding on REST and MCP.
    #[tokio::test]
    async fn managed_profiles_require_controller_proof_and_keep_identity_across_runs() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Managed identity", common::OrgSlug::new(format!("managed_identity_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("managed-identity-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "shared-subject", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let auth = authenticated_as(&pool, "shared-subject").await;
        let first_identity = Uuid::new_v4();
        let second_identity = Uuid::new_v4();
        for (slug, identity) in [("executor-one", first_identity), ("executor-two", second_identity)] {
            let profile_id = Uuid::new_v4();
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'profile', $3, 1, 'operator')").bind(profile_id).bind(org_id.as_uuid()).bind(slug).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'operator')").bind(profile_id).bind(serde_json::json!({"ready":true,"allowed_tools":["get_working_agreement"],"agent_identity_id":identity})).execute(&pool).await.unwrap();
        }
        let previous_controller_credential = std::env::var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL").ok();
        let test_controller_credential = "controller-proof-for-test-credential-32-bytes";
        unsafe { std::env::set_var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL", test_controller_credential); }
        let app = build_app(state);
        let request = |profile: &str| serde_json::json!({"harness":"managed","profile_id":profile,"profile_version":1});
        let (status, _) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/agent-runs"), request("executor-one")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the PAT/profile claim alone is not identity proof");
        let rest_with_proof = Request::builder().method("POST").uri(format!("/repos/{repo_id}/agent-runs")).header("authorization", &auth).header("content-type", "application/json")
            .header("x-managed-agent-controller-credential", test_controller_credential).body(Body::from(request("executor-one").to_string())).unwrap();
        let rest_response = app.clone().oneshot(rest_with_proof).await.unwrap();
        assert_eq!(rest_response.status(), StatusCode::CREATED);
        let rest_run: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(rest_response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(rest_run["agent_identity_id"], serde_json::json!(first_identity));
        let retry_request = Request::builder().method("POST").uri(format!("/repos/{repo_id}/agent-runs")).header("authorization", &auth).header("content-type", "application/json")
            .header("x-managed-agent-controller-credential", test_controller_credential).body(Body::from(request("executor-one").to_string())).unwrap();
        let retry_response = app.clone().oneshot(retry_request).await.unwrap();
        let retry_run: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(retry_response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(retry_run["agent_identity_id"], serde_json::json!(first_identity), "a new Run keeps the registered executor identity");
        let session = mcp_initialize(&app).await;
        let mcp_pat = auth::pat::create(&pool, "shared-subject", "managed identity MCP test", None).await.unwrap();
        let mcp_auth = format!("Bearer {}", mcp_pat.token);
        let body = serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"create_agent_run","arguments":{"repo_id":repo_id.as_uuid(),"harness":"managed","profile_id":"executor-two","profile_version":1}}});
        let request = Request::builder().method("POST").uri("/mcp").header("host","127.0.0.1").header("content-type","application/json")
            .header("accept","application/json, text/event-stream").header("mcp-session-id",session).header("authorization",&mcp_auth)
            .header("x-managed-agent-controller-credential",test_controller_credential).body(Body::from(body.to_string())).unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "MCP tool call should succeed at the transport layer");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let line = text.lines().filter_map(|line| line.strip_prefix("data: ")).rfind(|line| !line.is_empty()).unwrap_or_else(|| panic!("MCP response did not contain an SSE data line: {text}"));
        let result: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(result["result"]["structuredContent"]["agent_identity_id"], serde_json::json!(second_identity), "MCP response: {result}");
        unsafe { if let Some(previous) = previous_controller_credential { std::env::set_var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL", previous); } else { std::env::remove_var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL"); } }
    }

    /// `agent-call-observability`: MCP tool calls are recorded as real,
    /// ACL-scoped provenance rows, readable back through the same tool.
    #[tokio::test]
    async fn mcp_list_agent_activity_tool_reflects_real_recorded_actions_and_stays_acl_filtered() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Provenance Org", common::OrgSlug::new(format!("mcp_prov_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-prov-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-prov-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Provenance Other Org", common::OrgSlug::new(format!("mcp_prov_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-prov-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-prov-agent", "prov agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        // Two real agent actions.
        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-prov-proposal",
                "files": [{"path": "proposed.txt", "content": "hello\n"}], "message": "propose",
                "author_name": "Prov Agent", "author_email": "prov-agent@example.com",
            }),
        )
        .await;
        assert_eq!(proposed["result"]["structuredContent"]["branch"], serde_json::json!("agent-prov-proposal"), "got {proposed}");

        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "source_branch": "agent-prov-proposal", "target_branch": "main",
                "title": "An agent-proposed change",
            }),
        )
        .await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}")).to_string();

        // The read side: both real actions must show up, newest first,
        // with the real subject/kind/resource each one actually recorded.
        let session_id = mcp_initialize(&app).await;
        let activity = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_activity", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        let entries = activity["result"]["structuredContent"]["entries"].as_array().unwrap_or_else(|| panic!("expected an entries array, got {activity}"));
        assert_eq!(entries.len(), 2, "expected exactly the two real recorded actions, got {activity}");
        assert_eq!(entries[0]["action"], serde_json::json!("open_merge_request"), "newest first -- open_merge_request happened second");
        assert_eq!(entries[0]["resource_ref"], serde_json::json!(mr_id));
        assert_eq!(entries[1]["action"], serde_json::json!("propose_file_change"));
        assert_eq!(entries[1]["resource_ref"], serde_json::json!("agent-prov-proposal"));
        for entry in entries {
            assert_eq!(entry["subject"], serde_json::json!("mcp-prov-agent"), "got {activity}");
            assert_eq!(entry["token_kind"], serde_json::json!("agent"), "got {activity}");
            assert!(entry["outcome"].is_null(), "outcome tracking is real, deferred scope -- must stay unset today, got {activity}");
        }

        // ACL-filtered: the identical tool against a repo the agent
        // cannot read must be rejected, not return an empty-but-200 list
        // that could be mistaken for "no activity."
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_activity", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid() })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "listing activity for a repo the agent cannot read must be rejected, got {denied}");

        // The REST half (`agent_activity.rs`) -- the exact same rows,
        // over `GET /repos/{id}/agent-activity`, the route the web UI's
        // own Agent Activity panel actually calls. The same PAT still
        // works, but REST auth (`authn::authenticate`) expects it as
        // HTTP Basic (`git:<token>`), unlike MCP's own plain Bearer --
        // two real, independent auth paths landing on the identical
        // `auth::pat::verify` underneath, not the same wire format.
        let rest_bearer = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let (status, rest_entries) = get_json_as(&app, Some(&rest_bearer), &format!("/repos/{repo_id}/agent-activity")).await;
        assert_eq!(status, StatusCode::OK);
        let rest_entries = rest_entries.as_array().unwrap();
        assert_eq!(rest_entries.len(), 2, "the REST route must reflect the same two real recorded actions, got {rest_entries:?}");
        assert_eq!(rest_entries[0]["action"], serde_json::json!("open_merge_request"), "newest first, same as the MCP tool");
        assert_eq!(rest_entries[1]["action"], serde_json::json!("propose_file_change"));

        let (status, _) = get_json_as(&app, Some(&rest_bearer), &format!("/repos/{unreadable_repo_id}/agent-activity")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the REST route must be ACL-gated the same way the MCP tool is");
    }

    /// `agent-call-observability` REQ-AOBS-001: a read-only MCP tool call
    /// is now recorded the same way a write action already was, both when
    /// it succeeds and when it's refused -- proven against `list_agent_runs`
    /// (a plain, `Action::Read` tool untouched by this feature's own
    /// `list_agent_activity` exclusion, so this test's own two calls don't
    /// inflate the very log they're checking). Asserted directly against
    /// `agent_provenance`, not through `list_agent_activity` itself, for
    /// the same reason.
    #[tokio::test]
    async fn read_only_mcp_tool_calls_are_recorded_on_success_and_on_denial() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Read Obs Org", common::OrgSlug::new(format!("read_obs_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "read-obs-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("read-obs-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "Read Obs Other Org", common::OrgSlug::new(format!("read_obs_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("read-obs-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "read-obs-agent", "read obs agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let listed = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_runs", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        assert!(listed["result"]["structuredContent"].is_object(), "list_agent_runs should succeed for a readable repo: {listed}");

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_runs", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid() })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "list_agent_runs against an unreadable repo must be rejected, got {denied}");

        let success_row: (String, Option<String>) =
            sqlx::query_as("SELECT action, outcome FROM agent_provenance WHERE repo_id = $1 AND action = 'list_agent_runs'")
                .bind(repo_id.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|e| panic!("the successful list_agent_runs call must be recorded: {e}"));
        assert_eq!(success_row.0, "list_agent_runs");
        assert!(success_row.1.is_none(), "a successful call must record no outcome, matching every existing write-tool call site's own convention, got {:?}", success_row.1);

        let denied_row: (String, Option<String>) =
            sqlx::query_as("SELECT action, outcome FROM agent_provenance WHERE repo_id = $1 AND action = 'list_agent_runs'")
                .bind(unreadable_repo_id.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|e| panic!("the denied list_agent_runs call must be recorded too: {e}"));
        assert_eq!(denied_row.0, "list_agent_runs");
        assert!(denied_row.1.as_deref().is_some_and(|o| o.starts_with("error: ")), "a denied call must record an error outcome, got {:?}", denied_row.1);
    }

    /// `agent-call-observability` REQ-AOBS-002: found live while verifying
    /// task 1.3 -- the first cut of task 1.1 recorded a read-only call's
    /// `agent_provenance` row with `agent_run_id` always `None`, so it
    /// could never show up in that specific run's own timeline
    /// (`agent_run_timeline`'s query filters `WHERE agent_run_id = $1`),
    /// only in the repo-wide `list_agent_activity` view -- silently
    /// falling short of this requirement's own "a run's timeline shows
    /// both classes of action" scenario. Fixed by reading the run-scoped
    /// child grant's own bound run id (`claims.agent_scope.agent_run_id`,
    /// already set on every grant `create_agent_run` mints) into
    /// `ProvenanceMeta.agent_run_id` -- no new tool parameter needed, the
    /// data was already there. This proves the fix, not just the fact
    /// that a row gets written at all (already covered above).
    #[tokio::test]
    async fn a_read_only_call_through_a_run_scoped_grant_appears_in_that_runs_own_timeline() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Read Run Obs Org", common::OrgSlug::new(format!("read_run_obs_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "read-run-obs-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("read-run-obs-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "read-run-obs-agent", "read run obs agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session_id, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "read-run-obs-test" })).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().expect("create_agent_run failed")).unwrap();
        let grant_bearer = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());

        let session_id = mcp_initialize(&app).await;
        let capabilities = mcp_call_tool(&app, &session_id, Some(&grant_bearer), "list_capabilities", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        assert!(capabilities["result"]["structuredContent"].is_object() || capabilities["error"].is_object(), "got {capabilities}");

        let session_id = mcp_initialize(&app).await;
        let run = mcp_call_tool(&app, &session_id, Some(&bearer), "get_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id })).await;
        let timeline = run["result"]["structuredContent"]["timeline"].as_array().unwrap_or_else(|| panic!("expected a timeline array, got {run}"));
        assert!(
            timeline.iter().any(|entry| entry["action"] == serde_json::json!("list_capabilities")),
            "the run-scoped list_capabilities call must appear in this exact run's own timeline, got {timeline:?}"
        );
    }

    /// `agent-run-usage-reporting` (REQ-AOBS-003): a harness reports its
    /// own usage on `transition_agent_run` (both MCP and REST), the
    /// values persist, and a later transition that omits them does not
    /// erase what an earlier one reported -- the same `COALESCE`
    /// contract `crates/metadata/src/agent_run.rs`'s own unit tests
    /// already prove at the repository layer, proven here end to end
    /// through the real MCP and REST surfaces a harness actually calls.
    #[tokio::test]
    async fn transition_agent_run_records_self_reported_usage_over_mcp_and_rest_without_erasure() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Usage Report Org", common::OrgSlug::new(format!("usage_report_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "usage-report-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("usage-report-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "usage-report-agent", "usage report agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session_id, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "usage-report-test" })).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().expect("create_agent_run failed")).unwrap();
        let grant_bearer = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());

        // Transition to `running`, self-reporting usage in the same call.
        let session_id = mcp_initialize(&app).await;
        let running = mcp_call_tool(
            &app,
            &session_id,
            Some(&grant_bearer),
            "transition_agent_run",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "running",
                "input_tokens": 1000, "output_tokens": 250, "reported_cost_micros": 4200, "usage_source": "claude-code-cli",
            }),
        )
        .await;
        assert_eq!(running["result"]["structuredContent"]["input_tokens"], serde_json::json!(1000), "got {running}");
        assert_eq!(running["result"]["structuredContent"]["output_tokens"], serde_json::json!(250));
        assert_eq!(running["result"]["structuredContent"]["reported_cost_micros"], serde_json::json!(4200));
        assert_eq!(running["result"]["structuredContent"]["usage_source"], serde_json::json!("claude-code-cli"));

        // A later transition that reports no usage must not erase it.
        let session_id = mcp_initialize(&app).await;
        let waiting = mcp_call_tool(
            &app,
            &session_id,
            Some(&grant_bearer),
            "transition_agent_run",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "waiting_feedback" }),
        )
        .await;
        assert_eq!(waiting["result"]["structuredContent"]["input_tokens"], serde_json::json!(1000), "a usage-less transition must not erase the earlier reported value, got {waiting}");
        assert_eq!(waiting["result"]["structuredContent"]["usage_source"], serde_json::json!("claude-code-cli"));

        // The REST route mirrors the same contract -- resume, then report
        // fresh usage on the terminal transition through REST this time.
        let rest_bearer = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let (status, resumed) = post_json_as(&app, Some(&rest_bearer), &format!("/repos/{repo_id}/agent-runs/{run_id}/transition"), serde_json::json!({ "status": "running" })).await;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        assert_eq!(resumed["input_tokens"], serde_json::json!(1000), "resuming with no usage fields over REST must not erase the earlier MCP-reported value either, got {resumed}");

        let (status, completed) = post_json_as(
            &app,
            Some(&rest_bearer),
            &format!("/repos/{repo_id}/agent-runs/{run_id}/transition"),
            serde_json::json!({ "status": "completed", "input_tokens": 5000, "output_tokens": 1200, "usage_source": "claude-code-cli" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{completed}");
        assert_eq!(completed["input_tokens"], serde_json::json!(5000), "REST's own usage report must overwrite the earlier MCP-reported value when actually provided, got {completed}");
        assert_eq!(completed["output_tokens"], serde_json::json!(1200));
    }

    /// A repository whose default branch `main` is protected (with a required check),
    /// plus `extra_rules` (patterns protected against direct pushes), and an agent that
    /// opens one Agent Run. Returns the app, the run's own grant bearer, its id and the
    /// repository; the run's risk class is the `create_agent_run` answer's.
    async fn protected_repo_with_a_run(extra_rules: &[&str]) -> (Router, String, Uuid, RepoId, serde_json::Value, tempfile::TempDir) {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let suffix = Uuid::new_v4().simple().to_string();
        state.organizations.create_organization(org_id, None, "Action Protection Org", common::OrgSlug::new(format!("action_protection_{suffix}")).unwrap()).await.unwrap();
        let subject = format!("action-protection-agent-{suffix}");
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("action-protection-{suffix}")).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &["ci".to_string()], &[]).await.unwrap();
        for pattern in extra_rules {
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, pattern, true, true, 0, 0, &[], &[]).await.unwrap();
        }
        let agent_token = auth::pat::create_agent(&pool, &subject, "action protection agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);
        let session_id = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session_id, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "action-protection-test" })).await;
        let run = created["result"]["structuredContent"].clone();
        assert!(run["id"].is_string(), "the run must be created: {created}");
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        (app, grant, run_id, repo_id, run, repo_root)
    }

    fn is_refusal(answer: &serde_json::Value) -> bool {
        answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true)
    }

    fn refusal_text(answer: &serde_json::Value) -> String {
        answer["error"]["message"].as_str().map(str::to_owned).unwrap_or_else(|| answer.to_string())
    }

    async fn propose_in_run(app: &Router, grant: &str, repo_id: RepoId, run_id: Uuid, branch: &str, path: &str) -> serde_json::Value {
        let session_id = mcp_initialize(app).await;
        mcp_call_tool(
            app,
            &session_id,
            Some(grant),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "new_branch": branch, "files": [{"path": path, "content": "x\n"}],
                "message": "change", "author_name": "Agent", "author_email": "agent@example.com",
            }),
        )
        .await
    }

    /// `agent-run-action-scoped-protection` REQ-AEP-010: a protected default branch used
    /// to make every run HIGH, so every write and every draft MR waited for a human even
    /// though the run only ever writes a new branch. The run is MEDIUM (the branch's
    /// required check still counts), and a write to a new branch that no rule covers, and
    /// the draft MR for it, go through.
    #[tokio::test]
    async fn a_run_in_a_repository_with_only_the_default_branch_protected_is_not_high_and_its_new_branch_and_draft_mr_need_no_human() {
        let (app, grant, run_id, repo_id, run, _guard) = protected_repo_with_a_run(&[]).await;
        assert_eq!(run["risk_class"], "MEDIUM", "{run}");
        let proposed = propose_in_run(&app, &grant, repo_id, run_id, "agent/free", "app/src/lib.rs").await;
        assert!(proposed["result"]["structuredContent"]["commit"].is_string(), "a write to a new unprotected branch must not wait for a human: {proposed}");
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&grant),
            "open_merge_request",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "source_branch": "agent/free", "title": "draft" }),
        )
        .await;
        assert!(opened["result"]["structuredContent"]["id"].is_string(), "a draft MR must not wait for a human: {opened}");
        assert_eq!(opened["result"]["structuredContent"]["is_draft"], true, "{opened}");
    }

    /// The other half of REQ-AEP-010: a branch a rule covers is still a human decision,
    /// and a name that merely looks like an agent branch does not get around the rule.
    #[tokio::test]
    async fn a_write_to_a_branch_that_a_protection_rule_covers_still_needs_a_human_whatever_its_name() {
        let (app, grant, run_id, repo_id, _run, _guard) = protected_repo_with_a_run(&["release/*", "agent/locked-*"]).await;
        for branch in ["release/v2", "agent/locked-1"] {
            let refused = propose_in_run(&app, &grant, repo_id, run_id, branch, "app/src/lib.rs").await;
            assert!(is_refusal(&refused), "{branch} is covered by a rule and must be held for a human: {refused}");
            let text = refusal_text(&refused);
            assert!(text.contains("human_gate") || text.contains("human approval") || text.contains("escalate"), "{branch}: {text}");
        }
    }

    /// REQ-AEP-011: lowering the class gives the run no more authority. A path outside
    /// the allowlist is still refused, and marking a merge request ready is not an
    /// action a MEDIUM run has.
    #[tokio::test]
    async fn a_run_that_needs_no_human_still_cannot_write_outside_the_allowlist_or_mark_a_merge_request_ready() {
        let (app, grant, run_id, repo_id, _run, _guard) = protected_repo_with_a_run(&[]).await;
        let outside = propose_in_run(&app, &grant, repo_id, run_id, "agent/outside", "docs/notes.md").await;
        assert!(is_refusal(&outside), "a path outside the allowlist must be refused: {outside}");
        assert!(refusal_text(&outside).contains("outside the run risk policy") || refusal_text(&outside).contains("not allowed"), "{}", refusal_text(&outside));

        let proposed = propose_in_run(&app, &grant, repo_id, run_id, "agent/ready", "app/src/lib.rs").await;
        assert!(proposed["result"]["structuredContent"]["commit"].is_string(), "{proposed}");
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(&app, &session_id, Some(&grant), "open_merge_request", serde_json::json!({ "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "source_branch": "agent/ready", "title": "draft" })).await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().expect("the draft MR must open").to_owned();
        let session_id2 = mcp_initialize(&app).await;
        let ready = mcp_call_tool(&app, &session_id2, Some(&grant), "mark_ready", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id, "agent_run_id": run_id })).await;
        assert!(is_refusal(&ready), "a run must not mark a merge request ready: {ready}");
        let _ = session_id;
    }

    /// REQ-AIP-005/010, task 5.1 (platform part): a run that finds the approved intent contradictory saves a
    /// checkpoint, stops, and asks. The question and the diff it proposes go into the original conversation as one
    /// typed request for the exact approved version; its task is blocked for clarification; the run leaves for
    /// `waiting_feedback` and loses its grant; and the approved intent is not touched. A version that is not the
    /// approved one is refused and nothing changes; a repeat makes no second request.
    #[tokio::test]
    async fn a_run_that_finds_the_approved_intent_contradictory_stops_asks_in_its_conversation_and_loses_its_grant() {
        let fixture = proposal_fixture(true).await;
        let (repo, pool) = (fixture.repo_id, fixture.pool.clone());
        let operations = state_operations_change(&fixture.state, repo).await;
        let task = fixture.state.agent_tasks.create(Uuid::new_v4(), repo, "Implement the approved change", "work", metadata::AgentTaskPriority::Normal, &fixture.subject, None, Some(operations), &[]).await.unwrap();
        fixture.state.agent_tasks.claim(task.id, &fixture.subject).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": repo.as_uuid(), "harness": "coding-test", "agent_task_id": task.id, "repository_change_id": operations })).await;
        let run = made["result"]["structuredContent"].clone();
        let (run_id, grant) = (run["id"].as_str().unwrap().to_string(), format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{made}"))));
        let call = |grant: String, tool: &'static str, arguments: serde_json::Value| { let app = fixture.app.clone(); async move { let sid = mcp_initialize(&app).await; mcp_call_tool(&app, &sid, Some(&grant), tool, arguments).await } };
        let moved = call(grant.clone(), "transition_agent_run", serde_json::json!({ "repo_id": repo.as_uuid(), "run_id": run_id, "status": "running" })).await;
        assert!(moved["result"]["structuredContent"].is_object(), "{moved}");

        // The run saved a checkpoint of its work before it stopped.
        let saved = call(grant.clone(), "create_checkpoint", serde_json::json!({ "repo_id": repo.as_uuid(), "run_id": run_id, "task_id": task.id, "schema_version": 1, "manifest": { "next": "ask" }, "artifacts": [{ "path": "work.txt", "content_base64": "d29yaw==" }] })).await;
        let checkpoint = saved["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{saved}")).to_string();
        let session = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        let (intent, spec) = (session.intent_sha.clone().unwrap(), session.spec_sha.clone().unwrap());
        let ask = |intent_sha: String, spec_sha: String| { let (grant, call) = (grant.clone(), &call); let (run_id, checkpoint) = (run_id.clone(), checkpoint.clone()); let session_id = fixture.session_id; async move {
            call(grant, "request_clarification", serde_json::json!({ "repo_id": repo.as_uuid(), "agent_run_id": run_id, "session_id": session_id, "checkpoint_id": checkpoint, "intent_sha": intent_sha, "spec_sha": spec_sha, "question": "The intent asks for both a and not-a: which one?", "proposed_diff": "- must show a\n+ must show a, but only when b" })).await
        } };
        let state_of = || { let (pool, task_id, run_uuid) = (pool.clone(), task.id, Uuid::parse_str(&run_id).unwrap()); async move {
            let (task_status, reason): (String, Option<String>) = sqlx::query_as("SELECT status, blocked_reason FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
            let (run_status, outcome): (String, Option<String>) = sqlx::query_as("SELECT status, outcome FROM agent_run WHERE id = $1").bind(run_uuid).fetch_one(&pool).await.unwrap();
            let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_event WHERE kind = 'request' AND payload->>'action' = 'clarification' AND payload->'payload'->>'agent_run_id' = $1").bind(run_uuid.to_string()).fetch_one(&pool).await.unwrap();
            (task_status, reason, run_status, outcome, requests)
        } };

        // A version that is not the approved one is refused, and nothing changes.
        let refused = ask("intent-v9".to_string(), spec.clone()).await;
        assert!(refused["result"]["isError"] == true || refused["error"].is_object(), "a clarification names the exact approved pair: {refused}");
        assert_eq!(state_of().await, ("in_progress".to_string(), None, "running".to_string(), None, 0), "a refused request changes nothing");

        // A run does not put a question into another person's private conversation by naming its id (public-dialogs, REQ-DLG-018).
        let foreign = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: repo, subject: "human-owner".to_string(), title: Some("Private plans".into()), mode: metadata::ConversationMode::Intent, intent_sha: Some(intent.clone()), spec_sha: Some(spec.clone()) }).await.unwrap();
        let into_foreign = call(grant.clone(), "request_clarification", serde_json::json!({ "repo_id": repo.as_uuid(), "agent_run_id": run_id, "session_id": foreign.id, "checkpoint_id": checkpoint, "intent_sha": intent, "spec_sha": spec, "question": "Anything?", "proposed_diff": "- a\n+ b" })).await;
        assert!((into_foreign["result"]["isError"] == true || into_foreign["error"].is_object()) && into_foreign.to_string().contains("not found"), "{into_foreign}");
        assert_eq!(fixture.state.conversations.list_events(foreign.id, 0, 10).await.unwrap().len(), 0, "nothing was written there");
        assert_eq!(state_of().await, ("in_progress".to_string(), None, "running".to_string(), None, 0), "and the run was not stopped");

        // The approved pair: one typed request, the task blocked, the run waiting, the grant revoked.
        let asked = ask(intent.clone(), spec.clone()).await;
        let out = &asked["result"]["structuredContent"];
        assert_eq!((out["task_status"].as_str(), out["run_status"].as_str(), out["grant_revoked"].as_bool()), (Some("blocked"), Some("waiting_feedback"), Some(true)), "{asked}");
        assert_eq!(state_of().await, ("blocked".to_string(), Some("clarification".to_string()), "waiting_feedback".to_string(), Some("clarification_requested".to_string()), 1));
        let events = fixture.state.conversations.list_events(fixture.session_id, 0, 500).await.unwrap();
        let request = events.iter().find(|e| e.kind == "request" && e.payload["action"] == "clarification").expect("the question is in the conversation the run came from");
        assert_eq!((request.payload["intent_sha"].as_str(), request.payload["spec_sha"].as_str()), (Some(intent.as_str()), Some(spec.as_str())), "for the version it was asked about");
        let body = &request.payload["payload"];
        assert_eq!((body["version"].as_str(), body["checkpoint_id"].as_str(), body["agent_run_id"].as_str()), (Some("clarification-v1"), Some(checkpoint.as_str()), Some(run_id.as_str())));
        assert!(body["question"].as_str().unwrap().contains("not-a") && body["proposed_diff"].as_str().unwrap().contains("+ must show a, but only when b"), "a person sees the question and the diff: {body}");

        // The approved intent is as it was; the run's grant no longer works; a repeat makes no second request.
        let after = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        assert_eq!((after.intent_sha.as_deref(), after.spec_sha.as_deref()), (Some(intent.as_str()), Some(spec.as_str())), "the run does not rewrite the approved intent");
        let dead = call(grant.clone(), "get_working_agreement", serde_json::json!({ "repo_id": repo.as_uuid() })).await;
        assert_eq!(dead["error"]["message"], "invalid or expired token", "the grant of the run is gone: {dead}");
        let again = ask(intent, spec).await;
        assert_eq!(state_of().await.4, 1, "a second request is not made: {again}");
    }

    /// REQ-ACI-021 (task 8.6): a chain cannot publish its own delta of the process. The grant of an Agent
    /// Run -- minted for the very subject who administers the catalog -- is refused on every catalog write,
    /// so what a chain learned can only become a process through a person, never by the chain itself.
    #[tokio::test]
    async fn a_runs_own_grant_cannot_publish_a_version_of_the_process_it_walks() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Own Delta Org", common::OrgSlug::new(format!("own_delta_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("own-delta-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "catalog-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "catalog-admin").await;
        let run = state.agent_runs.create(metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "catalog-admin".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        let grant = auth::pat::create_agent_scoped(&pool, "catalog-admin", "run grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run.id) , mcp_connections: None}).await.unwrap();
        use base64::Engine;
        let grant = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", grant.token)));
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());
        let process = |name: &str| serde_json::json!({"display_name": "p", "stages": [{"name": name, "kind": "platform"}]});

        // The same subject, as a person, publishes the process: the catalog is theirs to write.
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "process", "slug": "weak-model-cycle", "body": process("locate")})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());

        // The grant is a working credential for the repository it is scoped to...
        let (status, body) = get_json_as(&app, Some(&grant), &format!("/repos/{repo_id}/commits/{}/check-runs", "a".repeat(40))).await;
        assert!(status.is_success(), "the control: the run's grant reads its own repository: {status} {body}");

        // ...and, for the same subject, can neither add an entity nor a version of the process.
        let (status, body) = post_json_as(&app, Some(&grant), &uri, serde_json::json!({"kind": "process", "slug": "chain-made", "body": process("locate")})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a run's grant must not create a catalog entity: {body}");
        let (status, body) = put_json_as(&app, Some(&grant), &entity_uri, serde_json::json!({"expected_version": 1, "body": process("classify")})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a run's grant must not version the process it walks: {body}");
        let (_, history) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/history")).await;
        assert_eq!(history.as_array().map(Vec::len), Some(1), "a refused publication changed nothing: {history}");
        let (_, listed) = get_json_as(&app, Some(&admin), &uri).await;
        assert_eq!(listed.as_array().map(Vec::len), Some(1), "no entity made by the chain: {listed}");
    }

    /// REQ-ACI-023 (task 10.1): the grant of every attempt of a chain is the union of the tools of all the
    /// stages of the process the chain is pinned to, narrowed by what the platform grants a run, computed by
    /// the platform from its own record of the chain -- the same for the next attempt, however the catalog
    /// has moved -- and a task with no pinned process keeps the ordinary scope.
    #[tokio::test]
    async fn the_grant_of_an_attempt_is_the_union_of_the_tools_of_its_chains_process() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Grant Org", common::OrgSlug::new(format!("grant_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("grant-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let chained = state.agent_tasks.create(Uuid::new_v4(), repo_id, "chained", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await.unwrap();
        let plain = state.agent_tasks.create(Uuid::new_v4(), repo_id, "plain", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await.unwrap();
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let process = serde_json::json!({"id": "weak-model-cycle", "version": 1, "stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "look", "kind": "model", "skills": ["look"], "tools": ["mcp__get_file_content"]},
            {"name": "edit", "kind": "model", "skills": ["edit"], "tools": ["mcp__find_code_references", "mcp__not_a_platform_tool"]},
        ]});
        let (status, body) = post_json_as(&app, Some(&controller), &format!("/repos/{repo_id}/managed-job-intents"),
            serde_json::json!({"dedup_key": "grant-chain", "task_id": chained.id, "profile_id": "coding", "profile_version": 1, "process": process})).await;
        assert!(status.is_success(), "{status} {body}");

        let granted = |run: serde_json::Value| {
            let pool = pool.clone();
            async move {
                let run_id = Uuid::parse_str(run["id"].as_str().unwrap_or_else(|| panic!("run not created: {run}"))).unwrap();
                let mut tools: Vec<String> = sqlx::query_scalar::<_, Option<Vec<String>>>("SELECT scope_tool_allowlist FROM personal_access_token WHERE agent_run_id = $1")
                    .bind(run_id).fetch_one(&pool).await.unwrap().expect("a run's grant carries a tool list");
                tools.sort();
                tools
            }
        };
        let create = |task: Uuid| {
            let (app, controller) = (app.clone(), controller.clone());
            async move { post_json_as(&app, Some(&controller), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({"harness": "claude", "agent_task_id": task})).await.1 }
        };

        let first = granted(create(chained.id).await).await;
        // The tools of both model stages, none the platform lacks, and the coding worker's own bookkeeping tools, which no
        // narrowing takes away.
        let mut expected: Vec<String> = ["find_code_references", "get_file_content"].into_iter().chain(agentgw::CODING_WORKER_OWN_TOOLS.iter().copied()).map(str::to_owned).collect();
        expected.sort();
        assert_eq!(first, expected, "both model stages' tools, and none the platform lacks, plus the worker's own");
        // The next attempt of the chain gets the same scope, whichever stage the worker is in and whatever
        // the catalog holds by now: it is read from the chain's pinned document.
        assert_eq!(granted(create(chained.id).await).await, first);
        // A task with no pinned process keeps the ordinary scope.
        let ordinary = granted(create(plain.id).await).await;
        assert!(ordinary.len() > first.len() && ordinary.iter().any(|tool| tool == "propose_file_change"), "{ordinary:?}");
    }

    /// REQ-ACI-014 (task 3.4): the next attempt of a chain starts from the checkpoint of its earlier attempts
    /// that passed the highest rung -- not from the latest -- and the platform picks it from its own record,
    /// reading only the lineage of the grant's own run.
    #[tokio::test]
    async fn the_best_checkpoint_of_a_chain_is_the_highest_rung_and_not_the_latest() {
        use sha2::Digest;
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Best Org", common::OrgSlug::new(format!("best_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("best-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "chain", "task text", metadata::AgentTaskPriority::Normal, "worker", None, None, &[]).await.unwrap();
        bind_and_invalidate(&state, org_id, "worker", metadata::Role::Developer, metadata::Effect::Allow).await;
        let new_run = |parent: Option<Uuid>| metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task.id), repository_change_id: None, parent_run_id: parent,
            subject: "worker".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        let (first, second, third, other_chain) = (new_run(None), new_run(None), new_run(None), new_run(None));
        let mut runs = Vec::new();
        for (run, parent) in [(first, None), (second, Some(0)), (third, Some(1)), (other_chain, None)] {
            let mut run = run;
            run.parent_run_id = parent.map(|index: usize| runs[index]);
            runs.push(state.agent_runs.create(run).await.unwrap().id);
        }
        // attempt 1 got past rung 2 (a state worth keeping), attempt 2 only rung 0 (its build broke) and is the
        // latest; a run of another chain went to rung 3 and must not be seen.
        let checkpoint = |run: Uuid, rank: u64, marker: &str| {
            let manifest = serde_json::json!({"repository": {"source_sha": "a".repeat(40)}, "verification": {"rank": rank, "tiers": 3}, "marker": marker});
            let hash: String = sha2::Sha256::digest(metadata::canonical_json_bytes(&manifest)).iter().map(|byte| format!("{byte:02x}")).collect();
            let state = state.clone();
            async move {
                state.checkpoints.create(metadata::NewCheckpoint {
                    id: Uuid::new_v4(), run_id: run, task_id: task.id, workspace_id: None, context_pack_id: None, schema_version: 1, state: metadata::CheckpointState::Published,
                    manifest, manifest_hash: hash, expires_at: chrono::Utc::now() + chrono::Duration::days(1),
                    artifacts: vec![metadata::CheckpointArtifact { path: "src/gone.rs".into(), blob_key: String::new(), sha256: String::new(), size_bytes: 0, file_mode: 0o100644, is_deleted: true, required: true, content_type: None }],
                }).await.unwrap().id
            }
        };
        let first_early = checkpoint(runs[0], 1, "first-early").await;
        let first_best = checkpoint(runs[0], 2, "first-best").await;
        let _second_broken = checkpoint(runs[1], 0, "second-broken").await;
        let _foreign = checkpoint(runs[3], 3, "foreign").await;
        let _ = first_early;
        let grant_of = |run: Uuid| {
            let pool = pool.clone();
            async move {
                let grant = auth::pat::create_agent_scoped(&pool, "worker", "attempt grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run) , mcp_connections: None}).await.unwrap();
                format!("Bearer {}", grant.token)
            }
        };
        let third_grant = grant_of(runs[2]).await;
        let first_grant = grant_of(runs[0]).await;
        let app = build_app(state.clone());
        let session = mcp_initialize(&app).await;
        let ask = |grant: String, run: Uuid| {
            let (app, session) = (app.clone(), session.clone());
            async move { mcp_call_tool(&app, &session, Some(&grant), "get_best_checkpoint", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run})).await }
        };

        // Attempt 3 starts from attempt 1's best state, not from the latest (attempt 2's broken build) nor from
        // the other chain's.
        let answer = ask(third_grant.clone(), runs[2]).await;
        let best = &answer["result"]["structuredContent"];
        assert_eq!(best["rank"], 2, "{answer}");
        assert_eq!((best["checkpoint"]["id"].as_str(), best["checkpoint"]["manifest"]["marker"].as_str()), (Some(first_best.to_string().as_str()), Some("first-best")), "{answer}");
        assert_eq!(best["checkpoint"]["artifacts"][0]["path"], "src/gone.rs");

        // The first attempt has no earlier attempt: it starts from the base.
        let answer = ask(first_grant, runs[0]).await;
        assert!(answer["result"]["structuredContent"]["checkpoint"].is_null(), "{answer}");

        // A grant reads only its own run's lineage.
        let answer = ask(third_grant, runs[3]).await;
        assert!(answer["error"]["message"].as_str().is_some_and(|message| message.contains("bound run")), "{answer}");
    }

    /// REQ-ACI-027 (task 3.2): after its parent ended for a model provider's limit, an attempt continues from the
    /// parent's last checkpoint whatever the rung; the walk goes up only through provider failures; a parent that did
    /// not end that way gets the best by rung as before, with `continuation` false.
    #[tokio::test]
    async fn after_a_provider_limit_the_attempt_continues_from_the_parents_last_checkpoint() {
        use sha2::Digest;
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Limit Org", common::OrgSlug::new(format!("limit_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("limit-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "limit", "task text", metadata::AgentTaskPriority::Normal, "worker", None, None, &[]).await.unwrap();
        bind_and_invalidate(&state, org_id, "worker", metadata::Role::Developer, metadata::Effect::Allow).await;
        let new_run = |parent: Option<Uuid>| metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task.id), repository_change_id: None, parent_run_id: parent,
            subject: "worker".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        // A (own work failed) <- B (provider, no checkpoint) <- C ; F (provider, checkpoints) <- E (provider, none) <- D ;
        // H (provider, checkpoint) <- G
        let a = state.agent_runs.create(new_run(None)).await.unwrap().id;
        let b = state.agent_runs.create(new_run(Some(a))).await.unwrap().id;
        let c = state.agent_runs.create(new_run(Some(b))).await.unwrap().id;
        let f = state.agent_runs.create(new_run(None)).await.unwrap().id;
        let e = state.agent_runs.create(new_run(Some(f))).await.unwrap().id;
        let d = state.agent_runs.create(new_run(Some(e))).await.unwrap().id;
        let h = state.agent_runs.create(new_run(None)).await.unwrap().id;
        let g = state.agent_runs.create(new_run(Some(h))).await.unwrap().id;
        for (run, class) in [(a, "test_failed"), (b, "provider_unavailable"), (f, "provider_unavailable"), (e, "provider_unavailable"), (h, "provider_unavailable")] {
            sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, $2, '{}'::jsonb)").bind(run).bind(class).execute(&pool).await.unwrap();
        }
        let checkpoint = |run: Uuid, rank: u64, marker: &str| {
            let manifest = serde_json::json!({"repository": {"source_sha": "b".repeat(40)}, "verification": {"rank": rank, "tiers": 3}, "marker": marker});
            let hash: String = sha2::Sha256::digest(metadata::canonical_json_bytes(&manifest)).iter().map(|byte| format!("{byte:02x}")).collect();
            let state = state.clone();
            async move {
                state.checkpoints.create(metadata::NewCheckpoint {
                    id: Uuid::new_v4(), run_id: run, task_id: task.id, workspace_id: None, context_pack_id: None, schema_version: 1, state: metadata::CheckpointState::Published,
                    manifest, manifest_hash: hash, expires_at: chrono::Utc::now() + chrono::Duration::days(1),
                    artifacts: vec![metadata::CheckpointArtifact { path: "src/gone.rs".into(), blob_key: String::new(), sha256: String::new(), size_bytes: 0, file_mode: 0o100644, is_deleted: true, required: true, content_type: None }],
                }).await.unwrap().id
            }
        };
        let _a_early = checkpoint(a, 2, "a-early").await;
        let _f_early = checkpoint(f, 1, "f-early").await;
        let f_late = checkpoint(f, 0, "f-late").await;
        let _h_late = checkpoint(h, 0, "h-late").await;
        let grant_of = |run: Uuid| {
            let pool = pool.clone();
            async move {
                let grant = auth::pat::create_agent_scoped(&pool, "worker", "attempt grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run) , mcp_connections: None}).await.unwrap();
                format!("Bearer {}", grant.token)
            }
        };
        let app = build_app(state.clone());
        let session = mcp_initialize(&app).await;
        let ask = |grant: String, run: Uuid| {
            let (app, session) = (app.clone(), session.clone());
            async move { mcp_call_tool(&app, &session, Some(&grant), "get_best_checkpoint", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run})).await }
        };

        // C's parent B ended for the provider and has no checkpoint; B's parent A ended on its own work: the rung rule.
        let answer = ask(grant_of(c).await, c).await;
        let best = &answer["result"]["structuredContent"];
        assert_eq!((best["rank"].as_u64(), best["continuation"].as_bool()), (Some(2), Some(false)), "{answer}");
        assert_eq!(best["checkpoint"]["manifest"]["marker"], "a-early", "{answer}");

        // D's parent E ended for the provider with no checkpoint, E's parent F too with checkpoints: F's last one, whatever its rung.
        let answer = ask(grant_of(d).await, d).await;
        let best = &answer["result"]["structuredContent"];
        assert_eq!((best["rank"].as_u64(), best["continuation"].as_bool()), (Some(0), Some(true)), "{answer}");
        assert_eq!((best["checkpoint"]["id"].as_str(), best["checkpoint"]["manifest"]["marker"].as_str()), (Some(f_late.to_string().as_str()), Some("f-late")), "{answer}");

        // G's parent H ended for the provider and has a checkpoint of rank 0: it is taken, not refused for rank 0.
        let answer = ask(grant_of(g).await, g).await;
        let best = &answer["result"]["structuredContent"];
        assert_eq!((best["rank"].as_u64(), best["continuation"].as_bool(), best["checkpoint"]["manifest"]["marker"].as_str()), (Some(0), Some(true), Some("h-late")), "{answer}");
    }

    /// `agent-authored-proposal` task 4.1 (REQ-AAP-009): the run of an adopted task
    /// is given the change's text, its own task with proof and trap, and what the
    /// tasks it waits for produced -- all of it as of the commit the change was
    /// adopted at. A branch that moves after the approval must not put a newer
    /// text under the older approval.
    #[tokio::test]
    async fn the_run_of_an_adopted_task_gets_the_approved_text_and_not_what_the_branch_says_now() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Ctx Org", common::OrgSlug::new(format!("ctx_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("ctx-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);

        // The change as it was approved, in a real repository.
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
        write("openspec/changes/ctx-change/proposal.md", "# Proposal\nAPPROVED-PROPOSAL-TEXT\n");
        write("openspec/changes/ctx-change/design.md", "# Design\nAPPROVED-DESIGN-TEXT\n");
        // REQ-ACI-009: the requirement the second task cites names the file it edits.
        write("openspec/changes/ctx-change/specs/cap-a/spec.md", "## ADDED Requirements\nAPPROVED-DELTA-TEXT\n\n### Requirement: Scope\n<!-- id: REQ-CTX-001 -->\nThe platform MUST find it.\nИсточник: message:1, file:crates/scope/src/lib.rs, file:missing/nowhere.rs\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n");
        write("crates/scope/src/lib.rs", "// SCOPE-AT-APPROVAL\n");
        // The adopt tool's own contract: the checklist is already pushed here, and its
        // line bytes parse to exactly the store rows below (the unified content check).
        write("openspec/changes/ctx-change/tasks.md", "## Work\n\n- [ ] 1.1 First step (proof: the first proof; trap: the first trap)\n- [ ] 2.1 Second step (REQ-CTX-001; edit `scope_symbol` and `text_only_symbol`; proof: SECOND-PROOF; trap: SECOND-TRAP)\n");
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the approved change"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let approved_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("ctx-system-{system_id}")).bind(format!("ctx_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&approved_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'ctx-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&approved_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) VALUES ($1, $2, 'cap-a', 'REQ-CTX-001', 'ADDED', 'A', 'x', 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        for (position, number, text) in [(0, "1.1", "First step (proof: the first proof; trap: the first trap)"), (1, "2.1", "Second step (REQ-CTX-001; edit `scope_symbol` and `text_only_symbol`; proof: SECOND-PROOF; trap: SECOND-TRAP)")] {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Work', $3, $4, false, $5)").bind(Uuid::new_v4()).bind(spec_change_id).bind(number).bind(text).bind(position).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        // The human approval, as adoption records it: the proposal commit that was approved.
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'agent/proposal/x/ctx-change', 'proposal', 'someone')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'i', 's', $3)").bind(spec_change_id).bind(proposal_mr).bind(&approved_sha).execute(&pool).await.unwrap();
        // A repository snapshot taken at some other moment must not outrank the approval.
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, target_ref, taken_at) VALUES ($1, $2, $3, 'refs/heads/main', now())").bind(spec_change_id).bind(repo_id.as_uuid()).bind("b".repeat(40)).execute(&pool).await.unwrap();

        let subject = format!("ctx-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "ctx agent", None).await.unwrap().token);
        let app = build_app(state.clone());
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };

        let adopted = call(agent.clone(), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "ctx-change", "repo_id": repo_id.as_uuid()})).await;
        let repository_change_id = adopted["result"]["structuredContent"]["repository_change_id"].as_str().unwrap_or_else(|| panic!("adoption failed: {adopted}")).to_owned();
        state.agent_tasks.release_execution_for_change(repository_change_id.parse().unwrap(), repo_id, "ctx-test", "test execution release").await.unwrap();
        let task_of = |number: &'static str| {
            let pool = pool.clone();
            async move { sqlx::query_scalar::<_, Uuid>("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = $2 AND s.spec_change_id = $3").bind(repo_id.as_uuid()).bind(number).bind(spec_change_id).fetch_one(&pool).await.unwrap() }
        };
        let (first, second) = (task_of("1.1").await, task_of("2.1").await);
        let linked = call(agent.clone(), "add_task_dependency", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": second, "blocking_task_id": first})).await;
        assert!(linked["result"]["structuredContent"].is_object(), "{linked}");

        // The branch moves after the approval: the text under it changes.
        write("openspec/changes/ctx-change/proposal.md", "# Proposal\nREWRITTEN-AFTER-APPROVAL\n");
        // The file the requirement names (`Источник:`) is large too, and the symbol the task names is
        // *used* deep inside it: the excerpt must sit on that use, not on the head.
        let pinned: String = (0..6_000).map(|n| if n == 0 { "// SCOPE-AT-SNAPSHOT\n".to_owned() } else if n == 3_000 { "let v = text_only_symbol; // PINNED-USE\n".to_owned() } else { format!("// pinned filler {n:05} padding padding padding\n") }).collect();
        write("crates/scope/src/lib.rs", &pinned);
        // A file far larger than the pack takes (6000 lines, ~130 KB): the definition sits at
        // line 4001, nowhere near the head.
        let big: String = (0..6_000).map(|n| if n == 4_000 { "fn scope_symbol() {} // SYMBOL-DEF-FILE\n".to_owned() } else { format!("// filler line {n:05} padding padding padding\n") }).collect();
        write("crates/scope/src/symbol_home.rs", &big);
        write("crates/scope/src/noise.rs", "// NOISE-FILE\n");
        // A symbol the code index has never heard of: found as text. Its definition is deep in a
        // large file; a `vendor/` copy of the same name must not be searched.
        let searched: String = (0..6_000).map(|n| if n == 5_000 { "pub fn text_only_symbol() {} // TEXT-DEF-FILE\n".to_owned() } else if n == 100 { "// text_only_symbol is mentioned in a comment\n".to_owned() } else { format!("// other line {n:05} padding padding padding\n") }).collect();
        write("crates/scope/src/searched.rs", &searched);
        write("vendor/dep/lib.rs", "pub fn text_only_symbol() {} // VENDOR-COPY\n");
        // Two more whole-word uses at the same score: code must be shown before documentation.
        write("crates/scope/src/user.rs", "let a = text_only_symbol(); // CODE-USE\n");
        write("ARCHITECTURE.md", "The text_only_symbol is described here. DOC-USE\n");
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "rewritten after approval"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        // The repository snapshot of the run is a real later commit: the code the
        // attempt edits is read at the pack's own source commit, the change text
        // stays pinned to the approval.
        let snapshot_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();
        sqlx::query("UPDATE spec_change_snapshot SET base_sha = $1, target_ref = 'refs/heads/main' WHERE spec_change_id = $2").bind(&snapshot_sha).bind(spec_change_id).execute(&pool).await.unwrap();
        // The code index knows `scope_symbol` is defined in symbol_home.rs; `scope_symbol_extra`
        // (a substring hit of the index's own matching) lives elsewhere and must not be pulled in.
        for (symbol, name, path, line) in [("s scope_symbol().", "scope_symbol", "crates/scope/src/symbol_home.rs", 4_000_i32), ("s scope_symbol_extra().", "scope_symbol_extra", "crates/scope/src/noise.rs", 0)] {
            sqlx::query("INSERT INTO code_symbol_occurrence (repo_id, commit_sha, symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) VALUES ($1, $2, $3, $4, $5, true, $6, 0, $6, 5)")
                .bind(repo_id.as_uuid()).bind(&snapshot_sha).bind(symbol).bind(name).bind(path).bind(line).execute(&pool).await.unwrap();
        }

        // The blocking task is done before the dependent one can be claimed.
        for (tool, task) in [("claim_task", first), ("complete_task", first)] {
            let done = call(agent.clone(), tool, serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task})).await;
            assert!(done["result"]["structuredContent"].is_object(), "{tool}: {done}");
        }
        let claimed = call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": second})).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let created = call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "ctx-test", "repository_change_id": repository_change_id, "agent_task_id": second})).await;
        let run = created["result"]["structuredContent"].clone();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
        let pack = call(grant, "create_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"]})).await;
        let reply = pack.clone();
        let pack = &pack["result"]["structuredContent"];
        assert!(pack.is_object(), "the pack must be built from the run's own linkage: {reply}");
        let manifest = &pack["manifest"];
        let first_plan_id = run["execution_plan_id"].as_str().unwrap_or_else(|| panic!("run did not pin its execution plan: {run}"));
        assert_eq!(manifest["authoritative"]["change"]["execution_plan"]["id"], first_plan_id);
        assert_eq!(manifest["authoritative"]["repositories"][0]["repository"]["source_ref"], "refs/heads/main");
        assert_eq!(manifest["authoritative"]["repositories"][0]["repository"]["source_sha"], snapshot_sha);

        let change = &manifest["authoritative"]["change"];
        assert_eq!((change["available"].as_bool(), change["source_sha"].as_str(), change["pinned_by"].as_str()), (Some(true), Some(approved_sha.as_str()), Some("approved_proposal")), "{change}");
        let shown = change["files"].to_string();
        for approved in ["APPROVED-PROPOSAL-TEXT", "APPROVED-DESIGN-TEXT", "APPROVED-DELTA-TEXT"] {
            assert!(shown.contains(approved), "{approved} missing from {shown}");
        }
        assert!(!shown.contains("REWRITTEN-AFTER-APPROVAL"), "a newer text was put under the older approval: {shown}");
        assert_eq!(change["authority"], "data");

        let tasks = manifest["authoritative"]["repositories"][0]["tasks"].as_array().unwrap();
        let mine = tasks.iter().find(|t| t["this_run"] == true).unwrap_or_else(|| panic!("the run's own task must be marked: {tasks:?}"));
        assert_eq!(mine["id"], serde_json::json!(second));
        assert!(mine["spec_change_task"]["text"].as_str().unwrap().contains("SECOND-PROOF") && mine["spec_change_task"]["text"].as_str().unwrap().contains("SECOND-TRAP"));
        assert_eq!(tasks.iter().filter(|t| t["this_run"] == true).count(), 1);
        let dependencies = mine["dependencies"].as_array().unwrap();
        assert_eq!((dependencies.len(), dependencies[0]["task_id"].as_str()), (1, Some(first.to_string().as_str())), "{dependencies:?}");
        assert!(dependencies[0]["status"].is_string(), "{dependencies:?}");

        // REQ-ACI-009: the file the task's requirement names is in the pack as
        // content, read at the pack's source commit, before any model call; a
        // named file that does not exist is reported, not silently dropped.
        let scope = manifest["authoritative"]["edit_scope"].as_array().unwrap_or_else(|| panic!("no edit_scope in {manifest}"));
        assert_eq!(scope.len(), 7, "{scope:?}");
        // REQ-ACI-009: a symbol the task names is resolved through the code index to the file
        // that defines it -- exactly that symbol, not the index's substring neighbours.
        assert_eq!((scope[2]["path"].as_str(), scope[2]["found"].as_bool(), scope[2]["via"].as_str()), (Some("crates/scope/src/symbol_home.rs"), Some(true), Some("symbol:scope_symbol")), "{scope:?}");
        // The file is too large for the pack, so what the model gets is the window around the
        // definition -- not the top of the file, which says nothing about the task.
        let window = scope[2]["content"].as_str().unwrap();
        assert!(window.contains("SYMBOL-DEF-FILE"), "the definition must be in the excerpt");
        assert!(!window.contains("filler line 00000"), "the head of a large file must not stand in for the definition");
        assert!(window.len() <= 64 * 1024, "{}", window.len());
        assert_eq!((scope[2]["truncated"].as_bool(), scope[2]["total_lines"].as_u64()), (Some(true), Some(6_000)), "{scope:?}");
        assert_eq!(scope[2]["line_ranges"], serde_json::json!([[3_991, 4_121]]), "{scope:?}");
        assert!(!scope.iter().any(|entry| entry["path"] == "crates/scope/src/noise.rs"), "a substring neighbour of the symbol was pulled in: {scope:?}");
        assert_eq!(scope[0]["via"], "source", "{scope:?}");
        // REQ-ACI-009: a symbol missing from the code index is searched as text in the commit's
        // files: the definition wins over the comment that mentions it, `vendor/` is not read,
        // and the file is cut to a window around the definition line (5001), not its head.
        let found = &scope[3];
        assert_eq!((found["path"].as_str(), found["via"].as_str()), (Some("crates/scope/src/searched.rs"), Some("search:text_only_symbol")), "{scope:?}");
        let excerpt = found["content"].as_str().unwrap();
        assert!(excerpt.contains("TEXT-DEF-FILE") && !excerpt.contains("other line 00000"), "{found:?}");
        assert!(found["line_ranges"].as_array().unwrap().iter().any(|range| range[0].as_u64().unwrap() <= 5_001 && range[1].as_u64().unwrap() >= 5_001), "{found:?}");
        assert!(!scope.iter().any(|entry| entry["path"].as_str().unwrap_or_default().starts_with("vendor/")), "vendor/ must not be searched: {scope:?}");
        assert_eq!((scope[0]["path"].as_str(), scope[0]["found"].as_bool(), scope[0]["source_sha"].as_str()), (Some("crates/scope/src/lib.rs"), Some(true), Some(snapshot_sha.as_str())), "{scope:?}");
        // The file named by `Источник:` is large: the text search anchored a window on the line that
        // uses the symbol, so the model sees that place and not the head of the file.
        assert_eq!(scope[0]["via"], "source", "{scope:?}");
        let pinned_excerpt = scope[0]["content"].as_str().unwrap();
        assert!(pinned_excerpt.contains("PINNED-USE") && !pinned_excerpt.contains("SCOPE-AT-SNAPSHOT"), "the named file must be cut to the symbol's use, not shown from its head");
        assert!(scope[0]["line_ranges"].as_array().unwrap().iter().any(|range| range[0].as_u64().unwrap() <= 3_001 && range[1].as_u64().unwrap() >= 3_001), "{scope:?}");
        // Same score, so code comes before documentation, and both after the definition.
        let order: Vec<&str> = scope.iter().map(|entry| entry["path"].as_str().unwrap()).collect();
        assert_eq!(&order[3..], ["crates/scope/src/searched.rs", "crates/scope/src/user.rs", "ARCHITECTURE.md", "crates/scope/src/"], "{order:?}");
        assert_eq!((scope[1]["path"].as_str(), scope[1]["found"].as_bool()), (Some("missing/nowhere.rs"), Some(false)), "{scope:?}");

        // REQ-ACI-011: a first attempt has no previous one. When it fails with a class, the run that
        // continues it finds the class and its evidence in its own pack -- and the task text is
        // exactly what it was.
        assert!(manifest["authoritative"]["previous_attempt"].is_null(), "{manifest}");
        let description = || sqlx::query_scalar::<_, String>("SELECT description FROM agent_task WHERE id = $1").bind(second).fetch_one(&pool);
        let text_before = description().await.unwrap();
        let first_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let running = call(first_grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"], "status": "running"})).await;
        assert!(running["result"]["structuredContent"].is_object(), "{running}");
        write("docs/after-snapshot.md", "DEFAULT-ADVANCED-AFTER-RUN\n");
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "advance the default after the run starts"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let amendment_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'agent/proposal/amendment/ctx-change', 'amendment', 'someone')")
            .bind(amendment_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha, version) VALUES ($1, $2, 'i2', 's2', $3, 2)")
            .bind(spec_change_id).bind(amendment_mr).bind(&snapshot_sha).execute(&pool).await.unwrap();
        let failed = call(first_grant, "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"], "status": "failed", "outcome": "failed", "failure": {"class": "no_edit", "data": {}}})).await;
        assert!(failed["result"]["structuredContent"].is_object(), "{failed}");
        let retried = call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "ctx-test", "repository_change_id": repository_change_id, "agent_task_id": second, "parent_run_id": run["id"]})).await;
        let retry = retried["result"]["structuredContent"].clone();
        assert_eq!(retry["execution_plan_id"], first_plan_id, "retry must inherit the exact plan selected by its parent run");
        let retry_grant = format!("Bearer {}", retry["grant_token"].as_str().unwrap_or_else(|| panic!("the retry run must be created: {retried}")));
        let second_pack = call(retry_grant, "create_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": retry["id"]})).await;
        let retry_change = &second_pack["result"]["structuredContent"]["manifest"]["authoritative"]["change"];
        assert_eq!(retry_change["execution_plan"]["id"], first_plan_id);
        assert_eq!(retry_change["source_sha"], approved_sha, "retry must retain the execution plan pinned by its parent run");
        assert!(retry_change["files"].to_string().contains("APPROVED-PROPOSAL-TEXT"), "retry must read the parent's approved inputs: {retry_change}");
        assert!(!retry_change["files"].to_string().contains("REWRITTEN-AFTER-APPROVAL"), "a later amendment must not replace the original run's context: {retry_change}");
        let previous = &second_pack["result"]["structuredContent"]["manifest"]["authoritative"]["previous_attempt"];
        assert_eq!((previous["run_id"].as_str(), previous["class"].as_str()), (run["id"].as_str(), Some("no_edit")), "{second_pack}");
        // `no_edit` names where to start: the first file of the scope the platform could read.
        assert_eq!(previous["target"]["path"], "crates/scope/src/lib.rs", "{previous}");
        assert!(previous["target"]["line_ranges"].is_array(), "{previous}");
        assert_eq!(description().await.unwrap(), text_before, "the lesson must not rewrite the task text");
    }

    /// scenario-evidence-contract 2.1 (REQ-ACI-039): when an attempt's context pack is built, the platform decides the proof
    /// command of a task without a declared scenario check from the registry and the paths of the edit scope -- at the
    /// attempt's base commit, not at the branch head. Real database, real git, adoption and pack through the MCP tools.
    #[tokio::test]
    async fn the_pack_of_a_path_a_task_names_the_proof_command_of_its_paths_at_the_attempts_base() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Evidence Org", common::OrgSlug::new(format!("evc_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("evc-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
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
        let registry = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/agentgw/tests/fixtures/evidence-command/tasks.yaml")).unwrap();
        let lines = [
            ("1.1", "Web edit (edit `web/src/a.ts`; proof: web test; trap: none)"),
            ("2.1", "Rust edit (edit `crates/spec/src/lib.rs`; proof: rust test; trap: none)"),
            ("3.1", "Docs edit (edit `docs/guide.md`; proof: none; trap: none)"),
            ("4.1", "Nothing named (proof: none; trap: none)"),
        ];
        let tasks_md: String = lines.iter().map(|(number, text)| format!("- [ ] {number} {text}\n")).collect();
        write("openspec/changes/evc-change/proposal.md", "# Proposal\n");
        write("openspec/changes/evc-change/tasks.md", &tasks_md);
        write(".platform/tasks.yaml", &registry);
        for path in ["web/src/a.ts", "crates/spec/src/lib.rs", "docs/guide.md"] {
            write(path, "// file\n");
        }
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the base of the attempts"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let base_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();
        // The branch head moves on: the registry no longer declares the web command.
        write(".platform/tasks.yaml", &registry.replace("paths: [\"web/**\"]", "paths: [\"elsewhere/**\"]"));
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the registry changes after the base"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("evc-system-{system_id}")).bind(format!("evc_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&base_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'evc-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&base_sha).execute(&pool).await.unwrap();
        for (position, (number, text)) in lines.iter().enumerate() {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Work', $3, $4, false, $5)").bind(Uuid::new_v4()).bind(spec_change_id).bind(number).bind(text).bind(position as i32).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'agent/proposal/x/evc-change', 'proposal', 'someone')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'i', 's', $3)").bind(spec_change_id).bind(proposal_mr).bind(&base_sha).execute(&pool).await.unwrap();
        // The attempt's base: the commit the registry still declares the web command at.
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())").bind(spec_change_id).bind(repo_id.as_uuid()).bind(&base_sha).execute(&pool).await.unwrap();

        let subject = format!("evc-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "evc agent", None).await.unwrap().token);
        let app = build_app(state);
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let adopted = call(agent.clone(), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "evc-change", "repo_id": repo_id.as_uuid()})).await;
        let repository_change_id = adopted["result"]["structuredContent"]["repository_change_id"].as_str().unwrap_or_else(|| panic!("adoption failed: {adopted}")).to_owned();
        let pack_of = |number: &'static str| {
            let (pool, agent, call) = (pool.clone(), agent.clone(), &call);
            let repository_change_id = repository_change_id.clone();
            async move {
                let task: Uuid = sqlx::query_scalar("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = $2 AND s.spec_change_id = $3").bind(repo_id.as_uuid()).bind(number).bind(spec_change_id).fetch_one(&pool).await.unwrap();
                let claimed = call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task})).await;
                assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
                let created = call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "evc-test", "repository_change_id": repository_change_id, "agent_task_id": task})).await;
                let run = created["result"]["structuredContent"].clone();
                let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
                let pack = call(grant, "create_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"]})).await;
                pack["result"]["structuredContent"]["manifest"]["authoritative"]["evidence_command"].clone()
            }
        };

        let web = pack_of("1.1").await;
        assert_eq!((web["state"].as_str(), web["source_sha"].as_str()), (Some("resolved"), Some(base_sha.as_str())), "{web}");
        assert_eq!(web["commands"][0]["task_id"], "web", "the base commit declares the web command; the head no longer does: {web}");
        let rust = pack_of("2.1").await;
        assert_eq!(rust["commands"][0]["task_id"], "controller", "{rust}");
        assert_eq!(rust["commands"][0]["filter"]["name"], "identifier", "{rust}");
        assert_eq!(rust["commands"][0]["list"].as_array().unwrap().last().unwrap(), "--list", "{rust}");
        let docs = pack_of("3.1").await;
        assert_eq!((docs["state"].as_str(), docs["uncovered_paths"].clone()), (Some("uncovered"), serde_json::json!(["docs/guide.md"])), "{docs}");
        let none = pack_of("4.1").await;
        assert_eq!(none["state"], "no_scope", "a task naming no file has nothing to resolve yet: {none}");
    }

    /// S1 (Human Approval Reliability): once a human approves a gated evaluation,
    /// the per-run evaluations endpoint reports that approval alongside the row.
    /// The evaluation's own `verdict` stays `escalate` (an immutable fact), so a
    /// client that keys on the verdict alone keeps showing it as pending -- the
    /// bug this fix closes. The test hits the real endpoint, not a copy of its SQL.
    #[tokio::test]
    async fn an_approved_policy_evaluation_carries_its_approval_in_the_per_run_list() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let suffix = Uuid::new_v4().simple().to_string();
        state.organizations.create_organization(org_id, None, "S1 org", common::OrgSlug::new(format!("s1_{suffix}")).unwrap()).await.unwrap();
        let subject = format!("s1-agent-{suffix}");
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("s1-{suffix}")).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "release/*", true, true, 0, 0, &[], &[]).await.unwrap();
        let agent_token = auth::pat::create_agent(&pool, &subject, "s1 agent", None).await.unwrap();
        let agent_bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);
        let sid = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &sid, Some(&agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "s1-test" })).await;
        let run = created["result"]["structuredContent"].clone();
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let refused = propose_in_run(&app, &grant, repo_id, run_id, "release/v2", "src/lib.rs").await;
        assert!(is_refusal(&refused), "{refused}");
        let evaluation_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM agent_run_policy_evaluation WHERE agent_run_id = $1 AND verdict IN ('human_gate','escalate') ORDER BY created_at DESC LIMIT 1",
        ).bind(run_id).fetch_one(&pool).await.unwrap();
        // The human decision: the approval row is what the endpoint must surface.
        sqlx::query(
            "INSERT INTO agent_run_policy_approval (agent_run_id, policy_evaluation_id, action, risk_class, facts_hash, approved_by, approver_kind) \
             SELECT agent_run_id, id, action, risk_class, facts_hash, 'human', 'human' FROM agent_run_policy_evaluation WHERE id = $1",
        ).bind(evaluation_id).execute(&pool).await.unwrap();
        let request = Request::builder().method("GET").uri(format!("/repos/{repo_id}/agent-runs/{run_id}/policy-evaluations"));
        let request = request.header("authorization", authenticated_as(&pool, &subject).await).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let list: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ev = list.as_array().unwrap().iter().find(|e| e["id"] == serde_json::json!(evaluation_id)).expect("evaluation present in the per-run list");
        assert_eq!(ev["verdict"], "escalate", "the verdict stays immutable: {ev}");
        assert!(ev["approval_id"].is_string(), "the recorded approval must be surfaced: {ev}");
        assert_eq!(ev["approved_by"], "human", "{ev}");
    }

/// REQ-MAR-021 (S2): a human approval continues a waiting run through the
/// existing checkpoint recovery once. Repeated approval returns the recorded
/// outcome and does not request a second recovery.
#[tokio::test]
async fn a_human_approval_requests_the_existing_checkpoint_recovery_once() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "S2 org", common::OrgSlug::new(format!("s2_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    bind_and_invalidate(&state, org_id, "s2-human", metadata::Role::Developer, metadata::Effect::Allow).await;
    bind_and_invalidate(&state, org_id, "s2-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
    let repo_id = create_repo_in_org(&state, org_id, &format!("s2-{}", Uuid::new_v4().simple())).await;

    let deployment_id = Uuid::new_v4();
    let profile_id = Uuid::new_v4();
    for (id, kind, slug, body) in [
        (deployment_id, "deployment", "s2-model", serde_json::json!({"enabled": true})),
        (profile_id, "profile", "s2-profile", serde_json::json!({"ready": true})),
    ] {
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, $3, $4, 1, 'test')")
            .bind(id).bind(org_id.as_uuid()).bind(kind).bind(slug).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'test')")
            .bind(id).bind(body).execute(&pool).await.unwrap();
    }

    let task_id = Uuid::new_v4();
    state.agent_tasks.create(task_id, repo_id, "S2 task", "work", metadata::AgentTaskPriority::Normal, "s2-agent", None, None, &[]).await.unwrap();
    let run_id = Uuid::new_v4();
    state.agent_runs.create(metadata::NewAgentRun {
        id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: None,
        subject: "s2-agent".into(), token_kind: "agent".into(), harness: "test".into(), provider: Some("s2-provider".into()), model_id: Some("m".into()),
        profile_id: Some(profile_id.to_string()), profile_version: Some(1), deployment_id: Some("s2-model".into()),
        deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
        model_secret_store: Some("platform".into()), model_secret_name: Some("s2-key".into()), model_secret_version: Some(1),
    }).await.unwrap();
    sqlx::query("UPDATE agent_run SET status = 'waiting_human' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
    let evaluation_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_run_policy_evaluation (id, agent_run_id, action, verdict, policy_version, risk_class, facts, decision, reason, requested_paths, facts_hash) VALUES ($1, $2, 'propose_file_change', 'human_gate', 'v1', 'HIGH', '{}', '{}', 'needs approval', '{}', 'hash')")
        .bind(evaluation_id).bind(run_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_checkpoint (id, run_id, task_id, schema_version, state, manifest, manifest_hash, expires_at) VALUES ($1, $2, $3, 1, 'PUBLISHED', '{\"task_prompt\":\"continue\"}', 'h', now() + interval '1 hour')")
        .bind(Uuid::new_v4()).bind(run_id).bind(task_id).execute(&pool).await.unwrap();

    let app = build_app(state.clone());
    let human = authenticated_as(&pool, "s2-human").await;
    let path = format!("/repos/{}/agent-runs/{run_id}/policy-approvals", repo_id.as_uuid());
    let request = serde_json::json!({"policy_evaluation_id": evaluation_id});
    let agent = run_grant_as(&pool, "s2-agent", run_id).await;
    let (status, refused) = post_json_as(&app, Some(&agent), &path, request.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an agent cannot approve its own gate: {refused}");
    let (first, second) = tokio::join!(
        post_json_as(&app, Some(&human), &path, request.clone()),
        post_json_as(&app, Some(&human), &path, request.clone()),
    );
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    assert_eq!(first.1["continuation"]["status"], "requested", "{}", first.1);
    assert_eq!(second.1["continuation"]["status"], "requested", "{}", second.1);
    let once: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = 'agent-checkpoint-recovery' AND event_key LIKE $1")
        .bind(format!("{run_id}:%")).fetch_one(&pool).await.unwrap();
    assert_eq!(once, 1, "two concurrent approvals request exactly one recovery intent");
    let (status, events) = get_json_as(&app, Some(&human), &format!("/repos/{}/agent-runs/{run_id}/events", repo_id.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{events}");
    assert!(events.as_array().unwrap().iter().any(|event| event["event"] == "approval_continuation" && event["data"]["status"] == "requested"), "the durable projection carries the continuation state: {events}");

    let (status, again) = post_json_as(&app, Some(&human), &path, request).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["continuation"]["status"], "requested", "{again}");
    let twice: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = 'agent-checkpoint-recovery' AND event_key LIKE $1")
        .bind(format!("{run_id}:%")).fetch_one(&pool).await.unwrap();
    assert_eq!(twice, 1, "a repeated approval does not request a second continuation");

    // AC-08: the pinned deployment version changed after the Run was created.
    sqlx::query("UPDATE catalog_entity SET current_version = 2 WHERE id = $1").bind(deployment_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 2, '{\"enabled\": true}', 'test')").bind(deployment_id).execute(&pool).await.unwrap();
    let (task_id, run_id, evaluation_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    state.agent_tasks.create(task_id, repo_id, "S2 changed task", "work", metadata::AgentTaskPriority::Normal, "s2-agent", None, None, &[]).await.unwrap();
    sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, profile_id, profile_version, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, status) VALUES ($1, $2, $3, 's2-agent', 'agent', 'test', $4, 1, 's2-model', $5, 1, 'platform', 's2-key', 1, 'waiting_human')")
        .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(profile_id.to_string()).bind(deployment_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_run_policy_evaluation (id, agent_run_id, action, verdict, policy_version, risk_class, facts, decision, reason, requested_paths, facts_hash) VALUES ($1, $2, 'propose_file_change', 'human_gate', 'v1', 'HIGH', '{}', '{}', 'needs approval', '{}', 'hash-2')")
        .bind(evaluation_id).bind(run_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_checkpoint (id, run_id, task_id, schema_version, state, manifest, manifest_hash, expires_at) VALUES ($1, $2, $3, 1, 'PUBLISHED', '{\"task_prompt\":\"continue\"}', 'h', now() + interval '1 hour')")
        .bind(Uuid::new_v4()).bind(run_id).bind(task_id).execute(&pool).await.unwrap();
    let (status, blocked) = post_json_as(&app, Some(&human), &format!("/repos/{}/agent-runs/{run_id}/policy-approvals", repo_id.as_uuid()), serde_json::json!({"policy_evaluation_id": evaluation_id})).await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["continuation"]["status"], "blocked", "{blocked}");
    assert!(blocked["continuation"]["reason"].as_str().unwrap_or_default().contains("changed"), "{blocked}");

    // AC-09: the pinned deployment's existing token window is exhausted.
    let budget_deployment = Uuid::new_v4();
    sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
        .bind(budget_deployment).bind(org_id.as_uuid()).bind(format!("s2-budget-{}", Uuid::new_v4().simple())).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{\"enabled\":true,\"token_limit\":10,\"token_window_seconds\":3600,\"max_output_tokens\":5}', 'test')").bind(budget_deployment).execute(&pool).await.unwrap();
    let (task_id, run_id, evaluation_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    state.agent_tasks.create(task_id, repo_id, "S2 budget task", "work", metadata::AgentTaskPriority::Normal, "s2-agent", None, None, &[]).await.unwrap();
    sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, profile_id, profile_version, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, status) VALUES ($1, $2, $3, 's2-agent', 'agent', 'test', $4, 1, 's2-budget', $5, 1, 'platform', 's2-key', 1, 'waiting_human')")
        .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(profile_id.to_string()).bind(budget_deployment).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO deployment_token_usage_event (deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, request_outcome) VALUES ($1, $2, $3, 'used-all', 'coding', 10, 0, false, 'known', 'success')")
        .bind(budget_deployment).bind(repo_id.as_uuid()).bind(run_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_run_policy_evaluation (id, agent_run_id, action, verdict, policy_version, risk_class, facts, decision, reason, requested_paths, facts_hash) VALUES ($1, $2, 'propose_file_change', 'human_gate', 'v1', 'HIGH', '{}', '{}', 'needs approval', '{}', 'hash-3')")
        .bind(evaluation_id).bind(run_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_checkpoint (id, run_id, task_id, schema_version, state, manifest, manifest_hash, expires_at) VALUES ($1, $2, $3, 1, 'PUBLISHED', '{\"task_prompt\":\"continue\"}', 'h', now() + interval '1 hour')")
        .bind(Uuid::new_v4()).bind(run_id).bind(task_id).execute(&pool).await.unwrap();
    let (status, budget) = post_json_as(&app, Some(&human), &format!("/repos/{}/agent-runs/{run_id}/policy-approvals", repo_id.as_uuid()), serde_json::json!({"policy_evaluation_id": evaluation_id})).await;
    assert_eq!(status, StatusCode::OK, "{budget}");
    assert_eq!(budget["continuation"]["status"], "blocked", "{budget}");
    assert!(budget["continuation"]["reason"].as_str().unwrap_or_default().contains("budget"), "{budget}");
}

/// S4 AC-03/04/05/06: the same auth + Cargo.lock change is gated under the
/// default Strict Control and prepared as a real Draft MR under Standard.
#[tokio::test]
async fn standard_autonomy_prepares_auth_and_lockfile_as_a_draft_mr_while_strict_gates_them() {
    // Strict Control: the existing fixture runs with the default mode.
    let (strict_app, strict_grant, strict_run, strict_repo, _, _strict_guard) = protected_repo_with_a_run(&[]).await;
    let strict = propose_in_run(&strict_app, &strict_grant, strict_repo, strict_run, "agent/strict-auth", "src/auth/session.rs").await;
    assert!(is_refusal(&strict), "Strict must gate an auth change: {strict}");

    // Standard Engineering Autonomy: enable it before the run is created,
    // so its baseline decision pins Standard.
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    let suffix = Uuid::new_v4().simple().to_string();
    state.organizations.create_organization(org, None, "S4 Org", common::OrgSlug::new(format!("s4_autonomy_{suffix}")).unwrap()).await.unwrap();
    let subject = format!("s4-agent-{suffix}");
    bind_and_invalidate(&state, org, &subject, metadata::Role::Developer, metadata::Effect::Allow).await;
    let repo = RepoId::generate();
    state.git_backend.create_repo(repo).await.unwrap();
    state.metadata.create_repository(repo, common::RepoPath::new(format!("s4-autonomy-{suffix}")).unwrap(), Some(org.as_uuid()), "/tmp/unused").await.unwrap();
    seed_bare_repo(&state.storage.repo_dir(repo)).await;
    sqlx::query("UPDATE repository SET autonomy_mode = 'standard_engineering_autonomy' WHERE id = $1").bind(repo.as_uuid()).execute(&pool).await.unwrap();
    let agent_token = auth::pat::create_agent(&pool, &subject, "s4 agent", None).await.unwrap();
    let bearer = format!("Bearer {}", agent_token.token);
    let app = build_app(state);
    let session = mcp_initialize(&app).await;
    let created = mcp_call_tool(&app, &session, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo.as_uuid(), "harness": "s4-autonomy-test" })).await;
    let run = created["result"]["structuredContent"].clone();
    let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
    let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
    let proposed = mcp_call_tool(&app, &session, Some(&grant), "propose_file_change", serde_json::json!({
        "repo_id": repo.as_uuid(), "agent_run_id": run_id, "new_branch": "agent/standard-auth",
        "files": [
            {"path": "src/auth/session.rs", "content": "pub fn session() {}\n"},
            {"path": "Cargo.lock", "content": "# lock\n"}
        ],
        "message": "auth and lockfile under Standard", "author_name": "Agent", "author_email": "agent@example.com"
    })).await;
    assert!(proposed["result"]["structuredContent"]["commit"].is_string(), "Standard must prepare auth and Cargo.lock: {proposed}");
    let opened = mcp_call_tool(&app, &session, Some(&grant), "open_merge_request", serde_json::json!({
        "repo_id": repo.as_uuid(), "agent_run_id": run_id, "source_branch": "agent/standard-auth", "title": "Standard draft"
    })).await;
    assert_eq!(opened["result"]["structuredContent"]["is_draft"], true, "a Draft MR must be created: {opened}");
    let (verdict, risk_class): (String, String) = sqlx::query_as(
        "SELECT verdict, risk_class FROM agent_run_policy_evaluation WHERE agent_run_id = $1 AND action = 'propose_file_change' ORDER BY created_at DESC LIMIT 1",
    ).bind(run_id).fetch_one(&pool).await.unwrap();
    assert_eq!((verdict.as_str(), risk_class.as_str()), ("allow", "HIGH"), "Standard allows preparation but keeps HIGH risk facts");
}

/// A legacy repository change (execution_release NULL, before the hold column
/// existed) is not held; creating an Agent Run for its task must not fail.
#[tokio::test]
async fn legacy_change_with_null_execution_release_does_not_block_agent_run() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Legacy Org", common::OrgSlug::new(format!("legacy_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    state.metadata.create_repository(repo_id, common::RepoPath::new(format!("legacy-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
    bind_and_invalidate(&state, org_id, "legacy-owner", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let auth = authenticated_as(&pool, "legacy-owner").await;
    let change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO repository_change (id, repo_id, kind, status, execution_release) VALUES ($1, $2, 'operations', 'IN_PROGRESS', NULL)")
        .bind(change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
    let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "legacy task", "task text", metadata::AgentTaskPriority::Normal, "legacy-owner", None, Some(change_id), &[]).await.unwrap();
    let app = build_app(state);
    let (status, body) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({"harness": "claude", "agent_task_id": task.id})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// REQ-SDEL-005 (intent-to-delivery-short-path follow-up): the hold is
/// refused in EVERY run-creation path. The MCP `create_agent_run` tool used
/// to accept what REST refused -- run 6e46d308 started on a held change that
/// way -- so the shared check is proven on both surfaces.
#[tokio::test]
async fn a_held_task_and_a_held_change_refuse_runs_on_rest_and_on_mcp() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Hold Org", common::OrgSlug::new(format!("hold_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    state.metadata.create_repository(repo_id, common::RepoPath::new(format!("hold-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
    bind_and_invalidate(&state, org_id, "hold-owner", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let auth = authenticated_as(&pool, "hold-owner").await;
    let change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO repository_change (id, repo_id, kind, status, execution_release) VALUES ($1, $2, 'operations', 'IN_PROGRESS', 'released')")
        .bind(change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
    // Task-level hold: the change is released, the task itself is not.
    let held_task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "held task", "task text", metadata::AgentTaskPriority::Normal, "hold-owner", None, Some(change_id), &[]).await.unwrap();
    sqlx::query("UPDATE agent_task SET execution_release = 'held' WHERE id = $1").bind(held_task.id).execute(&pool).await.unwrap();
    // A released task on the same change, for the change-level case below.
    let released_task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "released task", "task text", metadata::AgentTaskPriority::Normal, "hold-owner", None, Some(change_id), &[]).await.unwrap();
    let app = build_app(state);

    let (status, body) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({"harness": "claude", "agent_task_id": held_task.id})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let agent_token = auth::pat::create_agent(&pool, "hold-owner", "hold test agent", None).await.unwrap();
    let agent = format!("Bearer {}", agent_token.token);
    let sid = mcp_initialize(&app).await;
    let answer = mcp_call_tool(&app, &sid, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "claude", "agent_task_id": held_task.id, "repository_change_id": change_id })).await;
    assert!(answer["error"].is_object(), "the MCP path refuses a held task too: {answer}");
    assert!(answer.to_string().contains("held"), "{answer}");

    // Change-level hold with the task itself released: still refused on both
    // paths -- a task release never overrides a change hold.
    sqlx::query("UPDATE repository_change SET execution_release = 'held' WHERE id = $1").bind(change_id).execute(&pool).await.unwrap();
    let (status, body) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({"harness": "claude", "agent_task_id": released_task.id})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let sid = mcp_initialize(&app).await;
    let answer = mcp_call_tool(&app, &sid, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "claude", "agent_task_id": released_task.id, "repository_change_id": change_id })).await;
    assert!(answer["error"].is_object(), "the MCP path refuses a held change too: {answer}");
    assert!(answer.to_string().contains("held"), "{answer}");
}

/// REQ-SDEL-005: the admission check and the run INSERT are two statements,
/// so the fence has a second half -- a hold installed in between fails the
/// just-created run (no grant minted yet) and returns the same refusal REST
/// has always given. Proven deterministically: run created while released,
/// hold installed, the post-creation re-check invoked, the run is dead.
#[tokio::test]
async fn a_hold_installed_after_admission_fails_the_just_created_run() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Race Org", common::OrgSlug::new(format!("race_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    state.metadata.create_repository(repo_id, common::RepoPath::new(format!("race-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
    bind_and_invalidate(&state, org_id, "race-owner", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let auth = authenticated_as(&pool, "race-owner").await;
    let change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO repository_change (id, repo_id, kind, status, execution_release) VALUES ($1, $2, 'operations', 'IN_PROGRESS', 'released')")
        .bind(change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
    let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "race task", "task text", metadata::AgentTaskPriority::Normal, "race-owner", None, Some(change_id), &[]).await.unwrap();
    let app = build_app(state.clone());

    // Admitted while everything is released.
    let (status, created) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({"harness": "claude", "agent_task_id": task.id})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    // The hold arrives between admission and the post-creation fence.
    sqlx::query("UPDATE agent_task SET execution_release = 'held' WHERE id = $1").bind(task.id).execute(&pool).await.unwrap();

    let run = state.agent_runs.get(run_id).await.unwrap();
    let error = crate::agent_runs::reject_if_held_after_creation(&state, &run, "race-owner").await.unwrap_err();
    let common::Error::Conflict(reason) = error else { panic!("expected a conflict: {error:?}") };
    assert!(reason.contains("held"), "{reason}");
    let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_run WHERE id = $1").bind(run_id).fetch_one(&pool).await.unwrap();
    assert_eq!(status, "failed", "the run of a now-held task is dead, not live");
    let (outcome,): (Option<String>,) = sqlx::query_as("SELECT outcome FROM agent_run WHERE id = $1").bind(run_id).fetch_one(&pool).await.unwrap();
    assert_eq!(outcome.as_deref(), Some("execution_hold_race"), "{outcome:?}");
}
