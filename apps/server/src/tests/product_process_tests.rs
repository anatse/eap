use super::*;

    #[tokio::test]
    async fn product_process_read_route_returns_a_real_validated_git_definition() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (repo_id, _) = create_test_repo(&state, &format!("product-process-{}", Uuid::new_v4())).await;
        let source_sha = "6371cb19c4c030de2963cd2098f14262b5e67923";
        // The tests below build their own bindings on the schema-1 text of the document; the checked-in one is schema 2 now.
        let process_text = observation_variant_of(include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml"));
        let process = process_text.as_str();
        let process_v2 = process
            .replacen("schema_version: 1", "schema_version: 2\nexecution_mode: controller_driven", 1)
            .replacen(
                "    role: reader\n",
                "    role: reader\n    before_skills:\n      - skillset: research\n        version: 3\n    after_skills:\n      - skillset: format\n        version: 1\n    agent:\n      profile_id: discovery\n      profile_version: 4\n      backend: jenkins\n",
                1,
            );
        let parsed = spec::parse_product_process("ai-product-lifecycle", &process_v2)
            .expect("the v2 Git document must validate");
        let content_sha = parsed.content_sha.clone();
        state
            .spec
            .replace_specs(repo_id, None, spec::SpecScope::Repository, source_sha, &[])
            .await
            .unwrap();
        state.spec.replace_process_definitions(repo_id, source_sha, &[parsed]).await.unwrap();

        let auth = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);
        let (status, body) = get_json_as(&app, Some(&auth), &format!("/repos/{}/product-processes", repo_id.as_uuid())).await;

        assert_eq!(status, StatusCode::OK, "the published process read route must exist: {body}");
        assert_eq!(body[0]["slug"], "ai-product-lifecycle");
        assert_eq!(body[0]["source_sha"], source_sha);
        assert_eq!(body[0]["content_sha"], content_sha);
        assert_eq!(body[0]["document"]["stages"].as_array().unwrap().len(), 9);
        assert_eq!(body[0]["document"]["stages"][0]["track"], "discovery");
        assert_eq!(body[0]["document"]["stages"][4]["track"], "delivery");
        assert_eq!(body[0]["document"]["execution_mode"], "controller_driven");
        assert_eq!(body[0]["document"]["stages"][0]["role"], "reader", "RBAC role remains distinct from the agent profile");
        assert_eq!(body[0]["document"]["stages"][0]["agent"]["profile_id"], "discovery");
        assert_eq!(body[0]["document"]["stages"][0]["agent"]["backend"], "jenkins");
        assert_eq!(body[0]["document"]["stages"][0]["before_skills"][0]["skillset"], "research");
        assert_eq!(body[0]["document"]["stages"][0]["before_skills"][0]["version"], 3);
        assert_eq!(body[0]["document"]["stages"][0]["after_skills"][0]["skillset"], "format");
        assert_eq!(body[0]["document"]["transitions"][0]["condition"], "always");
    }

    #[tokio::test]
    async fn product_process_cancellation_without_managed_work_is_offered_to_controller() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (repo_id, _) = create_test_repo(&state, &format!("product-process-cancel-{}", Uuid::new_v4())).await;
        let source_sha = "6371cb19c4c030de2963cd2098f14262b5e67923";
        let process = include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml");
        let mut definition: spec::ProductProcessDefinition = serde_yaml::from_str(process).unwrap();
        definition.schema_version = 1;
        definition.execution_mode = spec::ProductProcessExecutionMode::Observation;
        for stage in &mut definition.stages {
            stage.agent = None;
            stage.before_skills.clear();
            stage.after_skills.clear();
        }
        let process_v1 = serde_yaml::to_string(&definition).unwrap();
        let definition = spec::parse_product_process("ai-product-lifecycle", &process_v1).unwrap();
        state.spec.replace_specs(repo_id, None, spec::SpecScope::Repository, source_sha, &[]).await.unwrap();
        state.spec.replace_process_definitions(repo_id, source_sha, &[definition]).await.unwrap();
        let change = state.spec.ensure_operations_change(repo_id).await.unwrap();
        let auth = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state.clone());
        let endpoint = format!("/repos/{}/changes/{}/product-process-executions", repo_id.as_uuid(), change.id);
        let (start_status, execution) = post_json_as(
            &app,
            Some(&auth),
            &endpoint,
            serde_json::json!({"process_slug":"ai-product-lifecycle","idempotency_key":"cancel-without-job"}),
        ).await;
        assert_eq!(start_status, StatusCode::CREATED, "the execution must be started through the real route: {execution}");
        let execution_id = Uuid::parse_str(execution["id"].as_str().unwrap()).unwrap();
        let (cancel_status, cancelling) = post_json_as(
            &app,
            Some(&auth),
            &format!("{endpoint}/{execution_id}/commands"),
            serde_json::json!({"action":"cancel","idempotency_key":"cancel","expected_revision":0,"reason":"cancel before dispatch"}),
        ).await;
        assert_eq!(cancel_status, StatusCode::ACCEPTED, "cancellation must be durably requested: {cancelling}");

        let (work_status, work) = get_json_as(&app, Some(&auth), "/product-process-executions/cancelling-work").await;
        assert_eq!(work_status, StatusCode::OK);
        assert!(work.as_array().unwrap().iter().any(|item| {
            item["execution_id"] == execution_id.to_string()
                && item["operation_key"].is_null()
                && item["run_id"].is_null()
        }), "an execution without a managed intent still needs a controller safe-boundary check: {work}");

        let (confirmation_status, confirmation) = post_json_as(
            &app,
            Some(&auth),
            &format!("/repos/{}/product-process-executions/{execution_id}/cancellation-confirmation", repo_id.as_uuid()),
            serde_json::json!({}),
        ).await;
        assert_eq!(confirmation_status, StatusCode::OK, "the controller can confirm no-job cancellation at a safe boundary: {confirmation}");
        assert_eq!(confirmation["confirmed"], true);
        let saved = state.spec.list_product_process_executions(repo_id, change.id).await.unwrap();
        assert_eq!(saved.iter().find(|item| item.id == execution_id).unwrap().status, "cancelled");
    }

    #[tokio::test]
    async fn product_process_commands_enforce_ownership_revision_and_resume_idempotency() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(
            org_id,
            None,
            "Product Process Commands",
            common::OrgSlug::new(format!("product_process_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;

        let process = include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml");
        let mut definition: spec::ProductProcessDefinition = serde_yaml::from_str(process).unwrap();
        definition.schema_version = 1;
        definition.execution_mode = spec::ProductProcessExecutionMode::Observation;
        for stage in &mut definition.stages {
            stage.agent = None;
            stage.before_skills.clear();
            stage.after_skills.clear();
        }
        let process_v1 = serde_yaml::to_string(&definition).unwrap();
        let source_sha = "6371cb19c4c030de2963cd2098f14262b5e67923";
        let mut repo_changes = Vec::new();
        for name in ["owned", "foreign"] {
            let repo_id = RepoId::generate();
            state.git_backend.create_repo(repo_id).await.unwrap();
            let disk_path = state.storage.repo_dir(repo_id);
            state.metadata.create_repository(
                repo_id,
                common::RepoPath::new(format!("{name}-{}", Uuid::new_v4().simple())).unwrap(),
                Some(org_id.as_uuid()),
                &disk_path.to_string_lossy(),
            ).await.unwrap();
            state.spec.replace_specs(repo_id, None, spec::SpecScope::Repository, source_sha, &[]).await.unwrap();
            let definition = spec::parse_product_process("ai-product-lifecycle", &process_v1).unwrap();
            state.spec.replace_process_definitions(repo_id, source_sha, &[definition]).await.unwrap();
            let change = state.spec.ensure_operations_change(repo_id).await.unwrap();
            repo_changes.push((repo_id, change.id));
        }
        let (repo_id, change_id) = repo_changes[0];
        let (foreign_repo_id, foreign_change_id) = repo_changes[1];
        let (foreign_execution, created) = state.spec
            .start_product_process_execution(foreign_repo_id, foreign_change_id, "ai-product-lifecycle", "foreign-execution", "alice")
            .await.unwrap();
        assert!(created);

        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;
        let app = build_app(state.clone());
        let endpoint = format!("/repos/{}/changes/{change_id}/product-process-executions", repo_id.as_uuid());
        let (start_status, execution) = post_json_as(
            &app,
            Some(&alice),
            &endpoint,
            serde_json::json!({"process_slug":"ai-product-lifecycle","idempotency_key":"owned-execution"}),
        ).await;
        assert_eq!(start_status, StatusCode::CREATED, "an authorized owner must start the execution: {execution}");
        let execution_id = execution["id"].as_str().unwrap();
        let commands = format!("{endpoint}/{execution_id}/commands");

        let (denied_status, denied) = post_json_as(
            &app,
            Some(&bob),
            &commands,
            serde_json::json!({"action":"pause","idempotency_key":"foreign-user","expected_revision":0,"reason":"must be denied"}),
        ).await;
        assert_eq!(denied_status, StatusCode::FORBIDDEN, "a valid PAT without repository ACL must not command this execution: {denied}");

        let foreign_object_uri = format!("/repos/{}/changes/{change_id}/product-process-executions/{}/commands", repo_id.as_uuid(), foreign_execution.id);
        let (foreign_status, foreign_body) = post_json_as(
            &app,
            Some(&alice),
            &foreign_object_uri,
            serde_json::json!({"action":"pause","idempotency_key":"foreign-object","expected_revision":0,"reason":"must stay scoped"}),
        ).await;
        assert_eq!(foreign_status, StatusCode::NOT_FOUND, "an execution from another repository/change must not resolve through this path: {foreign_body}");

        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, description, author_subject, repository_change_id, status) VALUES ($1,$2,'resume dispatch target','one task belongs to this execution','alice',$3,'open')")
            .bind(task_id).bind(repo_id.as_uuid()).bind(change_id).execute(&pool).await.unwrap();
        let attach_uri = format!("/repos/{}/tasks/{task_id}/product-process-execution", repo_id.as_uuid());
        let (attach_status, attached) = post_json_as(&app, Some(&alice), &attach_uri, serde_json::json!({"execution_id":execution_id})).await;
        assert_eq!(attach_status, StatusCode::OK, "the task must be explicitly attached before pause: {attached}");

        let pause = serde_json::json!({"action":"pause","idempotency_key":"pause-once","expected_revision":0,"reason":"operator requested pause"});
        let (pause_status, pausing) = post_json_as(&app, Some(&alice), &commands, pause.clone()).await;
        assert_eq!(pause_status, StatusCode::ACCEPTED, "pause must be durable before the controller confirms it: {pausing}");
        assert_eq!(pausing["status"], "pausing");
        let (stale_status, stale_body) = post_json_as(
            &app,
            Some(&alice),
            &commands,
            serde_json::json!({"action":"cancel","idempotency_key":"stale-cancel","expected_revision":0,"reason":"stale operator command"}),
        ).await;
        assert_eq!(stale_status, StatusCode::CONFLICT, "a command using an old revision must conflict: {stale_body}");
        let (pause_retry_status, pause_retry) = post_json_as(&app, Some(&alice), &commands, pause).await;
        assert_eq!(pause_retry_status, StatusCode::ACCEPTED);
        assert_eq!(pause_retry["history"].as_array().unwrap().len(), 1, "retrying pause must not append a second command event");

        let confirmation = format!("/repos/{}/product-process-executions/{execution_id}/pause-confirmation", repo_id.as_uuid());
        let (confirmation_status, confirmation_body) = post_json_as(&app, Some(&alice), &confirmation, serde_json::json!({})).await;
        assert_eq!(confirmation_status, StatusCode::OK, "idle execution can cross the pause boundary: {confirmation_body}");
        let resume = serde_json::json!({"action":"resume","idempotency_key":"resume-once","expected_revision":2,"reason":"operator resumed work"});
        let (resume_status, resumed) = post_json_as(&app, Some(&alice), &commands, resume.clone()).await;
        assert_eq!(resume_status, StatusCode::OK, "resume must durably reopen the owned task: {resumed}");
        assert_eq!(resumed["status"], "active");

        // Rebuilding the router over the same durable database models a server recovery.
        // Retrying the same command must return its recorded result without another dispatch.
        let recovered_app = build_app(state);
        let (recovered_status, recovered) = post_json_as(&recovered_app, Some(&alice), &commands, resume).await;
        assert_eq!(recovered_status, StatusCode::OK, "recovered command retry must return the original result: {recovered}");
        assert_eq!(recovered["id"], resumed["id"]);
        assert_eq!(recovered["revision"], resumed["revision"]);

        let dispatch_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE repo_id = $1 AND topic = 'task-status-changed' AND event_key LIKE 'product-process-resume:%' AND payload->>'task_id' = $2",
        ).bind(repo_id.as_uuid()).bind(task_id.to_string()).fetch_one(&pool).await.unwrap();
        assert_eq!(dispatch_count, 1, "resume and post-recovery retry must leave exactly one durable dispatch event");
        let command_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM product_process_execution_command WHERE execution_id = $1 AND idempotency_key IN ('pause-once','resume-once')",
        ).bind(execution["id"].as_str().unwrap().parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(command_count, 2, "each accepted idempotency key must have one durable command row");
        let stale_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM product_process_execution_command WHERE execution_id = $1 AND idempotency_key = 'stale-cancel'",
        ).bind(execution["id"].as_str().unwrap().parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(stale_count, 0, "a stale command must not be persisted");
    }

    #[tokio::test]
    async fn git_discovery_start_queues_one_explore_task_for_its_pinned_session() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(
            org_id, None, "Git Discovery Start",
            common::OrgSlug::new(format!("git_discovery_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let disk_path = state.storage.repo_dir(repo_id);
        state.metadata.create_repository(
            repo_id,
            common::RepoPath::new(format!("git-discovery-{}", Uuid::new_v4().simple())).unwrap(),
            Some(org_id.as_uuid()), &disk_path.to_string_lossy(),
        ).await.unwrap();
        state.system_repositories.add(org_id, repo_id, metadata::SystemRepositoryRole::Spec).await.unwrap();
        let provider = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Provider, "git-discovery-provider", &serde_json::json!({
            "display_name": "Git Discovery provider", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1",
            "secret_ref": {"store": "kubernetes", "name": "git-discovery-key", "version": 1}, "external": false, "enabled": true,
        }), "alice").await.unwrap();
        let deployment = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Deployment, "git-discovery-deployment", &serde_json::json!({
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
            "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256,
        }), "alice").await.unwrap();
        state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Assignment, "git-discovery-assignment", &serde_json::json!({
            "profile_id": profile_id.slug, "profile_version": 1,
            "scope": {"kind": "organization", "id": org_id.as_uuid()}, "effect": "allow", "enabled": true,
        }), "alice").await.unwrap();
        let profile_body = serde_json::json!({
            "ready": true, "capabilities": ["explore"], "isolation": "standard",
            "image": image, "service_account": "agent",
            "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256,
        });
        for expected_version in 1..44 {
            state.model_catalog.new_version(profile_id.id, expected_version, &profile_body, "alice").await.unwrap();
        }
        state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Runtime, "git-discovery-runtime", &serde_json::json!({
            "profile_id": profile_id.slug, "profile_version": 1, "role": "explore", "deployment": deployment.slug,
            "priority": 1, "max_concurrency": 1, "enabled": true,
        }), "alice").await.unwrap();
        let skillset_body = serde_json::json!({
            "display_name": "Git Discovery instructions",
            "notes": "PINNED-DISCOVERY-NOTE-ONE",
            "tools": ["mcp__semantic_search_specifications"],
        });
        let skillset = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Skillset, "git-discovery-notes", &skillset_body, "alice").await.unwrap();
        let process = include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml")
            .replace(
                "      profile_id: openai-compatible-explore-worker\n",
                "      profile_id: openai-compatible-explore-worker\n      skillsets:\n        - skillset: git-discovery-notes\n          version: 1\n",
            )
            .replace(
                "    adapter: discussion_intent\n    role: reader\n",
                "    adapter: discussion_intent\n    role: reader\n    before_skills:\n      - skillset: git-discovery-notes\n        version: 1\n    after_skills:\n      - skillset: git-discovery-notes\n        version: 1\n",
            )
            .replace(
                "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n",
                "  - id: review\n    track: delivery\n    adapter: review\n    role: maintainer\n    after_skills:\n      - skillset: git-discovery-notes\n        version: 1\n    agent:\n      profile_id: openai-compatible-explore-worker\n      profile_version: 44\n      backend: kubernetes_job\n",
            );
        let pinned_process = process.replacen(
            "      profile_id: openai-compatible-explore-worker\n",
            "      profile_id: openai-compatible-explore-worker\n      profile_version: 45\n",
            1,
        );
        let work = tempfile::tempdir().unwrap();
        let work_path = work.path().to_string_lossy().to_string();
        run_git(&["init", "--initial-branch=main"], &work_path).await;
        run_git(&["config", "user.email", "git-discovery@example.test"], &work_path).await;
        run_git(&["config", "user.name", "Git Discovery Test"], &work_path).await;
        let files = [
            ("openspec/processes/ai-product-lifecycle.yaml", process.clone()),
            ("openspec/changes/git-discovery/proposal.md", "# Git Discovery\n".to_string()),
            ("openspec/changes/git-discovery/tasks.md", "- [ ] 1. Explore the imported specification\n".to_string()),
            ("openspec/changes/git-discovery/scope.yaml", format!("repositories:\n  - repo_id: {repo_id}\n")),
            ("openspec/changes/git-discovery/specs/demo/spec.md", "## ADDED Requirements\n\n### Requirement: Discovery source\n<!-- id: REQ-GD-001 -->\nDiscovery MUST use the Git source.\n\n#### Scenario: Git source is pinned\n- **WHEN** Discovery starts\n- **THEN** the source commit is pinned\n".to_string()),
        ];
        for (path, content) in files {
            let target = work.path().join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, content).unwrap();
        }
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "publish Git Discovery specification"], &work_path).await;
        run_git(&["push", disk_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let source_sha = rev_parse(&work_path, "HEAD").await;
        let unpinned_source_sha = source_sha.clone();
        let importer = spec_import::SpecImportDeps {
            git_backend: state.git_backend.clone(), system_repositories: state.system_repositories.clone(),
            metadata: state.metadata.clone(), model_catalog: state.model_catalog.clone(), store: (*state.spec).clone(),
        };
        let event = serde_json::to_vec(&events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: "0".repeat(40), new: source_sha.clone() }).unwrap();
        assert!(matches!(spec_import::import(&importer, &event).await, dlq::HandlerOutcome::Handled));
        let definitions = state.spec.get_process_definitions(repo_id).await.unwrap();
        let definition = definitions.iter().find(|definition| definition.slug == "ai-product-lifecycle").unwrap();
        assert_eq!(definition.schema_version, 2, "Git importer must publish the controller-driven schema from the checked-in document");
        assert_eq!(definition.document["execution_mode"], "controller_driven");
        assert_eq!(definition.document["stages"][0]["role"], "reader");
        assert_eq!(definition.document["stages"][0]["agent"]["profile_id"], "openai-compatible-explore-worker");
        assert!(definition.document["stages"][0]["agent"].get("profile_version").is_none(),
            "Git's unversioned profile reference must remain absent in the imported REST projection");
        assert_eq!(definition.document["stages"][0]["agent"]["backend"], "kubernetes_job");
        assert_eq!(definition.document["stages"][0]["agent"]["skillsets"][0]["skillset"], "git-discovery-notes");
        let change_id: Uuid = sqlx::query_scalar("SELECT rc.id FROM repository_change rc JOIN spec_change c ON c.id = rc.spec_change_id WHERE c.repo_id = $1 AND c.slug = 'git-discovery'")
            .bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();

        let auth = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state.clone());
        let (rest_status, rest_definitions) = get_json_as(&app, Some(&auth), &format!("/repos/{}/product-processes", repo_id.as_uuid())).await;
        assert_eq!(rest_status, StatusCode::OK);
        assert!(rest_definitions[0]["document"]["stages"][0]["agent"].get("profile_version").is_none());
        let mcp_pat = auth::pat::create(&state.db_pool, "alice", "product process definition read", None).await.unwrap();
        let mcp_bearer = format!("Bearer {}", mcp_pat.token);
        let mcp_session = mcp_initialize(&app).await;
        let mcp_definitions = mcp_call_tool(&app, &mcp_session, Some(&mcp_bearer), "list_product_process_definitions",
            serde_json::json!({"repo_id":repo_id.as_uuid()})).await;
        assert!(mcp_definitions["result"]["structuredContent"]["definitions"][0]["document"]["stages"][0]["agent"].get("profile_version").is_none(),
            "MCP must preserve a current-profile link as unpinned");

        let sessions = format!("/repos/{}/conversations", repo_id.as_uuid());
        let (source_session_status, source_session) = post_json_as(&app, Some(&auth), &sessions, serde_json::json!({
            "mode":"intent", "title":"Original product discussion", "spec_sha":source_sha,
        })).await;
        assert_eq!(source_session_status, StatusCode::OK);
        state.conversations.append_event(metadata::NewConversationEvent {
            session_id: Uuid::parse_str(source_session["id"].as_str().unwrap()).unwrap(),
            client_event_id: "original-latest-message".into(), kind: "message".into(), actor_subject: "alice".into(),
            payload: serde_json::json!({"text":"Unselected latest message must never become the Explore task."}),
        }).await.unwrap();
        let endpoint = format!("/repos/{}/changes/{change_id}/product-process-executions", repo_id.as_uuid());
        let unresolved_request = serde_json::json!({
            "process_slug":"ai-product-lifecycle", "idempotency_key":"git-discovery-unresolved",
            "source_conversation_session_id":source_session["id"], "source_sha":source_sha,
            "instruction":"Investigate the pinned Git specification for this change.",
        });
        let (before_execution, before_task, before_outbox): (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM product_process_execution WHERE repo_id = $1 AND idempotency_key = 'git-discovery-unresolved'), \
                    (SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title = 'Explore Git Discovery: problem'), \
                    (SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND payload->>'task_id' IN \
                       (SELECT task.id::text FROM agent_task task JOIN product_process_execution execution ON execution.id = task.product_process_execution_id \
                         WHERE task.repo_id = $1 AND execution.idempotency_key LIKE 'git-discovery-%'))",
        ).bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
        let (unresolved_status, unresolved_body) = post_json_as(&app, Some(&auth), &endpoint, unresolved_request).await;
        assert_eq!(unresolved_status, StatusCode::CREATED, "a current-profile Git binding must resolve on a new Start: {unresolved_body}");
        assert_eq!(unresolved_body["resolved_profile_id"], "openai-compatible-explore-worker");
        assert_eq!(unresolved_body["resolved_profile_version"], 44, "Start must pin the current catalog version separately from the Git definition hash");
        assert_eq!(unresolved_body["resolved_skillsets"][0]["entity_id"], skillset.id.to_string());
        assert_eq!(unresolved_body["resolved_skillsets"][0]["skillset"], "git-discovery-notes");
        assert_eq!(unresolved_body["resolved_skillsets"][0]["version"], 1);
        assert_eq!(unresolved_body["resolved_skillsets"][0]["content"]["notes"], "PINNED-DISCOVERY-NOTE-ONE");
        assert_eq!(unresolved_body["resolved_skillsets"][0]["content_hash"].as_str().unwrap().len(), 64);
        let linked_task_id: Uuid = sqlx::query_scalar(
            "SELECT phase.agent_task_id FROM product_process_phase_invocation phase
              WHERE phase.execution_id = $1 AND phase.phase = 'main' ORDER BY phase.attempt_number LIMIT 1",
        )
            .bind(Uuid::parse_str(unresolved_body["id"].as_str().unwrap()).unwrap())
            .fetch_one(&state.db_pool).await.unwrap();
        let (_, linked_task) = get_json_as(&app, Some(&auth), &format!("/repos/{}/tasks/{linked_task_id}", repo_id.as_uuid())).await;
        assert_eq!(linked_task["resolved_skillsets"], unresolved_body["resolved_skillsets"], "the managed task REST read exposes the immutable stage pin used for dispatch");
        assert_eq!(unresolved_body["source_conversation_session_id"], source_session["id"]);
        assert_ne!(unresolved_body["conversation_session_id"], source_session["id"], "Discovery must run in a separate Explore session");
        let (source_session_events, source_mode): (i64, String) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM conversation_event WHERE session_id = $1), mode FROM conversation_session WHERE id = $1",
        )
            .bind(Uuid::parse_str(source_session["id"].as_str().unwrap()).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!((source_session_events, source_mode.as_str()), (1, "intent"), "starting Discovery must preserve the original dialogue and its mode");
        let task_description: String = sqlx::query_scalar(
            "SELECT task.description FROM agent_task task
               JOIN product_process_phase_invocation phase ON phase.agent_task_id = task.id
              WHERE phase.execution_id = $1 AND phase.phase = 'main' ORDER BY phase.attempt_number LIMIT 1",
        )
            .bind(Uuid::parse_str(unresolved_body["id"].as_str().unwrap()).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert!(task_description.contains("Investigate the pinned Git specification"));
        assert!(!task_description.contains("Unselected latest message"), "a source message is context, never an implicit task");
        assert!(unresolved_body["definition"]["stages"][0]["agent"].get("profile_version").is_none(), "execution binding must not rewrite its Git definition snapshot");
        assert_eq!(unresolved_body["definition_sha"], definition.source_sha);
        assert_eq!(unresolved_body["content_sha"], definition.content_sha);
        let retry_request = serde_json::json!({
            "process_slug":"ai-product-lifecycle", "idempotency_key":"git-discovery-unresolved",
            "source_conversation_session_id":source_session["id"], "source_sha":source_sha,
            "instruction":"Investigate the pinned Git specification for this change.",
        });
        let (retry_status, retry_body) = post_json_as(&app, Some(&auth), &endpoint, retry_request.clone()).await;
        assert_eq!(retry_status, StatusCode::OK);
        assert_eq!(retry_body["id"], unresolved_body["id"]);
        assert_eq!(retry_body["resolved_skillsets"], unresolved_body["resolved_skillsets"], "idempotent Start returns the original immutable skill content");
        assert_eq!(retry_body["phase_invocations"], unresolved_body["phase_invocations"], "idempotent Start returns the same durable phase attempts and task links");
        let mut different_source_request = retry_request.clone();
        different_source_request["source_conversation_session_id"] = serde_json::json!(Uuid::new_v4());
        let (different_source_status, _) = post_json_as(&app, Some(&auth), &endpoint, different_source_request).await;
        assert_eq!(different_source_status, StatusCode::CONFLICT, "an idempotency key cannot be rebound to another source dialogue");
        let mut different_session_flow = retry_request.clone();
        different_session_flow.as_object_mut().unwrap().remove("source_conversation_session_id");
        different_session_flow["session_id"] = unresolved_body["conversation_session_id"].clone();
        let (different_session_status, _) = post_json_as(&app, Some(&auth), &endpoint, different_session_flow).await;
        assert_eq!(different_session_status, StatusCode::CONFLICT, "an internally prepared session cannot be rebound as caller-prepared context");
        let mcp_retry = mcp_call_tool(&app, &mcp_session, Some(&mcp_bearer), "start_product_process_execution", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "repository_change_id": change_id, "process_slug": "ai-product-lifecycle",
            "idempotency_key": "git-discovery-unresolved", "source_conversation_session_id": source_session["id"],
            "source_sha": source_sha, "instruction": "Investigate the pinned Git specification for this change.",
        })).await;
        assert_eq!(mcp_retry["result"]["structuredContent"]["execution"]["id"], unresolved_body["id"], "MCP retry must return the same REST-created execution");
        assert_eq!(mcp_retry["result"]["structuredContent"]["execution"]["resolved_profile_version"], 44);
        assert_eq!(mcp_retry["result"]["structuredContent"]["execution"]["resolved_skillsets"], unresolved_body["resolved_skillsets"]);
        state.model_catalog.new_version(skillset.id, 1, &serde_json::json!({
            "display_name": "Git Discovery instructions", "notes": "PINNED-DISCOVERY-NOTE-TWO", "tools": []
        }), "alice").await.unwrap();
        let (after_skill_update_status, after_skill_update_retry) = post_json_as(&app, Some(&auth), &endpoint, retry_request.clone()).await;
        assert_eq!(after_skill_update_status, StatusCode::OK);
        assert_eq!(after_skill_update_retry["resolved_skillsets"], unresolved_body["resolved_skillsets"], "catalog edits do not retarget an existing invocation");
        state.model_catalog.new_version(profile_id.id, 44, &serde_json::json!({
            "ready": true, "capabilities": ["explore"], "isolation": "standard",
            "image": image, "service_account": "agent",
            "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256,
        }), "alice").await.unwrap();
        let (after_update_status, after_update_retry) = post_json_as(&app, Some(&auth), &endpoint, retry_request).await;
        assert_eq!(after_update_status, StatusCode::OK);
        assert_eq!(after_update_retry["id"], unresolved_body["id"]);
        assert_eq!(after_update_retry["resolved_profile_version"], 44, "retry must return the original pin without resolving against the newer catalog");
        let pinned_execution_id = Uuid::parse_str(unresolved_body["id"].as_str().unwrap()).unwrap();
        let phase_tasks: Vec<(String, Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT phase.phase, phase.agent_task_id, task.repository_change_id, change.kind
               FROM product_process_phase_invocation phase
               JOIN agent_task task ON task.id = phase.agent_task_id
               JOIN repository_change change ON change.id = task.repository_change_id
              WHERE phase.execution_id = $1 ORDER BY phase.phase_order",
        ).bind(pinned_execution_id).fetch_all(&state.db_pool).await.unwrap();
        assert_eq!(phase_tasks.len(), 3, "all pinned phases survive catalogue updates");
        assert!(phase_tasks.iter().all(|(_, task_id, _, kind)| *task_id != Uuid::nil() && kind == "operations"),
            "pre-DAG phases use the standing operations trace so the real gateway accepts their Run: {phase_tasks:?}");
        assert_eq!(unresolved_body["phase_invocations"][2]["resolved_skillsets"][0]["content"]["notes"], "PINNED-DISCOVERY-NOTE-ONE",
            "after hook retains its immutable exact-version skillset content after the catalogue advances");

        let agent_pat = auth::pat::create_agent(&state.db_pool, "alice", "product-process phase test", None).await.unwrap();
        let agent_bearer = format!("Bearer {}", agent_pat.token);
        let mut phase_run_ids = Vec::new();
        for (phase_name, phase_task_id, phase_change_id, _) in &phase_tasks {
            let claimed = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "claim_task", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "task_id": phase_task_id,
            })).await;
            assert!(claimed["result"]["structuredContent"]["id"].is_string(), "{phase_name} task should open only after its predecessor: {claimed}");
            let created = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "create_agent_run", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "harness": format!("phase-{phase_name}-test"),
                "agent_task_id": phase_task_id, "repository_change_id": phase_change_id,
            })).await;
            let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create {phase_name} Run failed: {created}"))).unwrap();
            let running = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "running", "summary": format!("{phase_name} phase started"),
            })).await;
            assert_eq!(running["result"]["structuredContent"]["status"], "running", "phase Run follows the real lifecycle: {running}");
            if phase_name == "before" {
                let premature = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "complete_task", serde_json::json!({
                    "repo_id": repo_id.as_uuid(), "task_id": phase_task_id,
                })).await;
                assert!(premature["error"]["message"].as_str().is_some_and(|message| message.contains("requires a completed Agent Run")),
                    "a phase task cannot finish while its real Agent Run is still running: {premature}");
                let still_running: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1")
                    .bind(phase_task_id).fetch_one(&state.db_pool).await.unwrap();
                assert_eq!(still_running, "in_progress", "rejected completion leaves the phase task claimed");
            }
            if phase_name == "main" {
                let published = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "publish_explore_result", serde_json::json!({
                    "repo_id": repo_id.as_uuid(), "agent_run_id": run_id,
                    "answer": "The imported proposal contains the investigated problem statement.", "grounded": true,
                    "sources": [{"tool":"mcp__semantic_search_files", "kind":"file", "reference":"openspec/changes/git-discovery/proposal.md", "revision":source_sha}],
                    "tool_calls": [{"round":1, "name":"mcp__semantic_search_files", "arguments":{"query":"problem statement"}, "ok":true, "sources":1}],
                })).await;
                assert!(published["result"]["structuredContent"].is_object(), "main phase publishes a real typed Discovery result: {published}");
                let before_after_completion = state.spec.list_product_process_executions(repo_id, change_id).await.unwrap().into_iter().find(|item| item.id == pinned_execution_id).unwrap();
                assert_eq!(before_after_completion.current_stage_id, "problem", "main result cannot advance past an unfinished after phase");
            }
            let finished = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "completed",
                "summary": format!("{phase_name} phase finished"), "outcome": "verified",
            })).await;
            assert_eq!(finished["result"]["structuredContent"]["status"], "completed", "phase Run must finish before its task: {finished}");
            let completed = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "complete_task", serde_json::json!({
                "repo_id": repo_id.as_uuid(), "task_id": phase_task_id,
            })).await;
            assert!(completed["result"]["structuredContent"]["id"].is_string(), "{phase_name} phase task completes through the normal task lifecycle: {completed}");
            phase_run_ids.push(run_id);
        }
        let review_mr_id = Uuid::new_v4();
        sqlx::query("UPDATE product_process_execution SET current_stage_id = 'review' WHERE id = $1")
            .bind(pinned_execution_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main','agent/human-review-hook','Human review hook','alice','open')")
            .bind(review_mr_id).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1")
            .bind(phase_tasks[1].1).bind(review_mr_id).execute(&state.db_pool).await.unwrap();
        // `review_to_acceptance` declares `review_approved` (condition-to-requires), and the platform applies it at this human review: the
        // change needs a commit with a person's approval on it. The MR above is a bare row without a head, so the commit and the
        // approval row are written the way the producers write them.
        let approved_sha = "a".repeat(40);
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'alice', 'agent', 'propose_file_change', 'agent/human-review-hook', $2, $3, $4)")
            .bind(repo_id.as_uuid()).bind(change_id).bind(phase_tasks[1].1).bind(&approved_sha).execute(&state.db_pool).await.unwrap();
        metadata::evidence::record(&state.db_pool, &metadata::evidence::NewEvidence {
            repo_id,
            subject_kind: metadata::evidence::SubjectKind::Commit,
            subject_ref: approved_sha.clone(),
            predicate_type: "review.submitted".to_owned(),
            predicate: serde_json::json!({ "state": "approved", "author_kind": "human", "reviewer": "alice" }),
            produced_by_kind: metadata::evidence::ProducerKind::Human,
            produced_by_id: "alice".to_owned(),
            repository_change_id: Some(change_id),
            agent_task_id: None,
        }).await.unwrap();
        let review_endpoint = format!("/repos/{}/merge-requests/{review_mr_id}/reviews", repo_id.as_uuid());
        let (review_status, review) = post_json_as(&app, Some(&auth), &review_endpoint, serde_json::json!({"state":"approved"})).await;
        assert_eq!(review_status, StatusCode::OK, "the real human decision must be accepted: {review}");
        let review_id = Uuid::parse_str(review["id"].as_str().unwrap()).unwrap();
        let hook_outbox_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE repo_id = $1 AND topic = 'product-process-human-gate' AND payload->>'review_id' = $2",
        ).bind(repo_id.as_uuid()).bind(review_id.to_string()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(hook_outbox_count, 1, "a positive durable human gate must atomically enqueue after-hook dispatch");
        assert!(state.spec.queue_product_process_human_review_hooks(pinned_execution_id, review_id, review_mr_id).await.unwrap());
        assert!(state.spec.queue_product_process_human_review_hooks(pinned_execution_id, review_id, review_mr_id).await.unwrap(),
            "redelivery must preserve the original human phase and pinned hook");

        type HumanPhaseRow = (String, i32, String, Option<Uuid>, Option<Uuid>, Option<String>, Option<i32>, serde_json::Value);
        let human_phases: Vec<HumanPhaseRow> =
            sqlx::query_as("SELECT phase, phase_order, status, agent_task_id, agent_run_id, resolved_profile_id, resolved_profile_version, resolved_skillsets
                              FROM product_process_phase_invocation WHERE execution_id = $1 AND stage_id = 'review'
                              ORDER BY phase_order, attempt_number")
                .bind(pinned_execution_id).fetch_all(&state.db_pool).await.unwrap();
        assert_eq!(human_phases.len(), 2, "the human main and one pinned after hook are durable phases");
        assert_eq!((human_phases[0].0.as_str(), human_phases[0].2.as_str(), human_phases[0].3, human_phases[0].4),
            ("main", "succeeded", None, None), "human main records the decision without a fake Agent Run");
        assert_eq!((human_phases[1].0.as_str(), human_phases[1].1, human_phases[1].2.as_str()),
            ("after", 1, "pending"));
        assert_eq!(human_phases[1].5.as_deref(), Some("openai-compatible-explore-worker"));
        assert_eq!(human_phases[1].6, Some(44), "review hook pins the stage profile version");
        assert_eq!(human_phases[1].7[0]["content"]["notes"], "PINNED-DISCOVERY-NOTE-ONE");
        let review_hook_task = human_phases[1].3.unwrap();
        let hook_task: (Uuid, Vec<String>, serde_json::Value) = sqlx::query_as(
            "SELECT task.repository_change_id, task.skill_tags, phase.resolved_skillsets
               FROM agent_task task JOIN product_process_phase_invocation phase ON phase.agent_task_id = task.id
              WHERE task.id = $1",
        ).bind(review_hook_task).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(hook_task.1, vec!["explore".to_owned(), "product-process-profile:openai-compatible-explore-worker@44".to_owned()]);
        assert_eq!(hook_task.2[0]["content"]["notes"], "PINNED-DISCOVERY-NOTE-ONE");
        let claimed_hook = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "claim_task", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "task_id": review_hook_task,
        })).await;
        assert_eq!(claimed_hook["result"]["structuredContent"]["id"], review_hook_task.to_string());
        let review_hook_run = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "create_agent_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "harness": "phase-human-review-after-test",
            "agent_task_id": review_hook_task, "repository_change_id": hook_task.0,
        })).await;
        let review_hook_run_id = Uuid::parse_str(review_hook_run["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
        let started_hook = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": review_hook_run_id, "status": "running", "summary": "human review after hook started",
        })).await;
        assert_eq!(started_hook["result"]["structuredContent"]["status"], "running");
        let finished_hook = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": review_hook_run_id, "status": "completed",
            "summary": "human review after hook finished", "outcome": "verified",
        })).await;
        assert_eq!(finished_hook["result"]["structuredContent"]["status"], "completed");
        let completed_hook = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "complete_task", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "task_id": review_hook_task,
        })).await;
        assert_eq!(completed_hook["result"]["structuredContent"]["id"], review_hook_task.to_string());
        let final_review_execution = state.spec.list_product_process_executions(repo_id, change_id).await.unwrap()
            .into_iter().find(|item| item.id == pinned_execution_id).unwrap();
        assert_eq!(final_review_execution.current_stage_id, "acceptance", "human review advances only after the pinned after Run completes");
        assert!(final_review_execution.phase_invocations.iter().filter(|phase| phase.stage_id == "review")
            .all(|phase| phase.status == "succeeded"));
        assert_eq!(final_review_execution.phase_invocations.iter().find(|phase| phase.agent_task_id == Some(review_hook_task)).unwrap().agent_run_id,
            Some(review_hook_run_id));

        let completed_phases = state.spec.list_product_process_executions(repo_id, change_id).await.unwrap().into_iter().find(|item| item.id == pinned_execution_id).unwrap();
        assert_eq!(completed_phases.current_stage_id, "acceptance", "review advances only after its pinned after phase completes");
        let discovery_phases = completed_phases.phase_invocations.iter().filter(|phase| phase.stage_id == "problem").collect::<Vec<_>>();
        assert!(discovery_phases.iter().all(|phase| phase.status == "succeeded" && phase.agent_run_id.is_some()),
            "every agent-driven Discovery phase keeps its invocation and Run link");
        assert_eq!(discovery_phases.iter().filter_map(|phase| phase.agent_run_id).collect::<Vec<_>>(), phase_run_ids);
        assert!(discovery_phases.iter().all(|phase|
            phase.result.as_ref().is_some_and(|result| result["outcome"] == "verified")),
            "each Discovery phase exposes the actual terminal Agent Run result");

        let next_start = mcp_call_tool(&app, &mcp_session, Some(&mcp_bearer), "start_product_process_execution", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "repository_change_id": change_id, "process_slug": "ai-product-lifecycle",
            "idempotency_key": "git-discovery-next-version",
            "source_sha": source_sha, "instruction": "Investigate the pinned Git specification for this change.",
        })).await;
        assert_eq!(next_start["result"]["structuredContent"]["created"], true, "a new MCP key resolves the catalog again");
        assert_eq!(next_start["result"]["structuredContent"]["execution"]["resolved_profile_version"], 45);
        let failed_execution_id = Uuid::parse_str(next_start["result"]["structuredContent"]["execution"]["id"].as_str().unwrap()).unwrap();
        let before_task_id: Uuid = sqlx::query_scalar(
            "SELECT task.id FROM agent_task task JOIN product_process_phase_invocation phase ON phase.agent_task_id = task.id
              WHERE phase.execution_id = $1 AND phase.phase = 'before'",
        ).bind(failed_execution_id).fetch_one(&state.db_pool).await.unwrap();
        let (claim_status, _) = post_json_as(&app, Some(&auth), &format!("/repos/{}/tasks/{before_task_id}/claim", repo_id.as_uuid()), serde_json::json!({})).await;
        assert_eq!(claim_status, StatusCode::OK, "the first phase task can be claimed by the normal task lifecycle");
        let operations_trace: Uuid = sqlx::query_scalar("SELECT repository_change_id FROM agent_task WHERE id = $1")
            .bind(before_task_id).fetch_one(&state.db_pool).await.unwrap();
        let failed_run = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "create_agent_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "harness": "phase-before-failure-test",
            "agent_task_id": before_task_id, "repository_change_id": operations_trace,
        })).await;
        let failed_run_id = failed_run["result"]["structuredContent"]["id"].as_str()
            .unwrap_or_else(|| panic!("create failing before Run failed: {failed_run}"));
        let _ = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": failed_run_id, "status": "running", "summary": "before started",
        })).await;
        let failed = mcp_call_tool(&app, &mcp_session, Some(&agent_bearer), "transition_agent_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": failed_run_id, "status": "failed",
            "summary": "before failed", "outcome": "phase_failed",
        })).await;
        assert_eq!(failed["result"]["structuredContent"]["status"], "failed", "a failing hook records the actual Run terminal state: {failed}");
        let failed_phase: (String, Option<serde_json::Value>) = sqlx::query_as(
            "SELECT status, result FROM product_process_phase_invocation WHERE agent_run_id = $1",
        ).bind(Uuid::parse_str(failed_run_id).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(failed_phase.0, "failed", "a failed Agent Run blocks the hook");
        assert_eq!(failed_phase.1.as_ref().unwrap()["outcome"], "phase_failed", "the failure result remains visible");
        let running_phase: String = sqlx::query_scalar("SELECT status FROM product_process_phase_invocation WHERE agent_task_id = $1")
            .bind(before_task_id).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(running_phase, "failed", "phase checkpoint follows the real Agent Run failure");
        let (cancel_status, _) = post_json_as(&app, Some(&auth), &format!("/repos/{}/tasks/{before_task_id}/cancel", repo_id.as_uuid()), serde_json::json!({})).await;
        assert_eq!(cancel_status, StatusCode::OK, "a failed before hook is represented by the existing task cancellation path");
        let (phase_status, blocked_count, current_stage): (String, i64, String) = sqlx::query_as(
            "SELECT (SELECT status FROM product_process_phase_invocation WHERE agent_task_id = $1),
                    (SELECT count(*) FROM agent_task WHERE product_process_execution_id = $2 AND status = 'blocked'),
                    current_stage_id FROM product_process_execution WHERE id = $2",
        ).bind(before_task_id).bind(failed_execution_id).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(phase_status, "cancelled", "failed before phase checkpoint survives restart");
        assert_eq!(blocked_count, 2, "main and after phases stay blocked when before fails");
        assert_eq!(current_stage, "problem", "failed before phase cannot advance the stage");
        let (after_execution, after_task, after_outbox, working_sessions): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM product_process_execution WHERE repo_id = $1 AND idempotency_key = 'git-discovery-unresolved'), \
                    (SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title = 'Explore Git Discovery: problem'), \
                    (SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND payload->>'task_id' IN \
                       (SELECT task.id::text FROM agent_task task JOIN product_process_execution execution ON execution.id = task.product_process_execution_id \
                         WHERE task.repo_id = $1 AND execution.idempotency_key LIKE 'git-discovery-%')), \
                    (SELECT count(*) FROM conversation_session WHERE repo_id = $1 AND client_key = $2)",
        ).bind(repo_id.as_uuid()).bind(format!("{change_id}:ai-product-lifecycle:git-discovery-unresolved"))
            .fetch_one(&state.db_pool).await.unwrap();
        assert_eq!((after_execution, after_task, after_outbox), (before_execution + 1, before_task + 2, before_outbox + 15),
            "two new-key starts and the review after hook persist their task and lifecycle events");
        assert_eq!(working_sessions, 1, "REST and MCP retries must reuse the one transactionally prepared Explore session");

        std::fs::write(work.path().join("openspec/processes/ai-product-lifecycle.yaml"), &pinned_process).unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "pin current profile for legacy Start"], &work_path).await;
        run_git(&["push", disk_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let source_sha = rev_parse(&work_path, "HEAD").await;
        let pin_event = serde_json::to_vec(&events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: unpinned_source_sha, new: source_sha.clone() }).unwrap();
        assert!(matches!(spec_import::import(&importer, &pin_event).await, dlq::HandlerOutcome::Handled));
        let repinned = state.spec.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(repinned[0].document["stages"][0]["agent"]["profile_version"], 45);

        let sessions = format!("/repos/{}/conversations", repo_id.as_uuid());
        let session_request = serde_json::json!({"mode":"explore", "client_key":format!("{change_id}:ai-product-lifecycle:git-discovery-once"), "spec_sha":source_sha});
        let (session_status, session) = post_json_as(&app, Some(&auth), &sessions, session_request.clone()).await;
        assert_eq!(session_status, StatusCode::OK, "preparing Git Discovery should return one Explore session: {session}");
        let (_, prepared_again) = post_json_as(&app, Some(&auth), &sessions, session_request).await;
        assert_eq!(prepared_again["id"], session["id"], "repeating preparation must reuse the working session");

        let endpoint = format!("/repos/{}/changes/{change_id}/product-process-executions", repo_id.as_uuid());
        let request = serde_json::json!({
            "process_slug":"ai-product-lifecycle", "idempotency_key":"git-discovery-once",
            "session_id":session["id"], "source_sha":source_sha,
            "instruction":"Investigate the pinned Git specification for this change.",
        });
        let (start_status, started) = post_json_as(&app, Some(&auth), &endpoint, request.clone()).await;
        assert_eq!(start_status, StatusCode::CREATED, "Git Start must create its execution: {started}");
        let (retry_status, retried) = post_json_as(&app, Some(&auth), &endpoint, request).await;
        assert_eq!(retry_status, StatusCode::OK);
        assert_eq!(retried["id"], started["id"]);
        let task_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE product_process_execution_id = $1 AND 'explore' = ANY(skill_tags)")
            .bind(Uuid::parse_str(started["id"].as_str().unwrap()).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(task_count, 3, "Start retries must preserve the ordered before/main/after task chain");
        let phases: Vec<(String, i32, String)> = sqlx::query_as(
            "SELECT phase, phase_order, status FROM product_process_phase_invocation
              WHERE execution_id = $1 ORDER BY phase_order",
        ).bind(Uuid::parse_str(started["id"].as_str().unwrap()).unwrap()).fetch_all(&state.db_pool).await.unwrap();
        assert_eq!(phases, vec![("before".into(), 0, "pending".into()), ("main".into(), 1, "pending".into()), ("after".into(), 2, "pending".into())]);
        assert_eq!(started["phase_invocations"].as_array().unwrap().len(), 3, "REST execution read exposes durable phase pins");
        let tags: Vec<String> = sqlx::query_scalar("SELECT skill_tags FROM agent_task WHERE product_process_execution_id = $1 AND title = 'Explore Git Discovery: problem'")
            .bind(Uuid::parse_str(started["id"].as_str().unwrap()).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert!(tags.contains(&"product-process-profile:openai-compatible-explore-worker@45".to_owned()), "the durable Explore task must carry the resolved current profile pin");
        let outbox_count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND payload->>'task_id' IN (SELECT id::text FROM agent_task WHERE product_process_execution_id = $1)")
            .bind(Uuid::parse_str(started["id"].as_str().unwrap()).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(outbox_count, 1, "the same task must have one durable controller event");

        state.model_catalog.new_version(profile_id.id, 45, &serde_json::json!({
            "ready": false, "capabilities": ["explore"], "isolation": "standard",
            "image": image, "service_account": "agent",
            "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256,
        }), "alice").await.unwrap();
        std::fs::write(work.path().join("openspec/processes/ai-product-lifecycle.yaml"), &process).unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "restore current profile reference"], &work_path).await;
        run_git(&["push", disk_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let unavailable_source_sha = rev_parse(&work_path, "HEAD").await;
        let unavailable_event = serde_json::to_vec(&events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: source_sha, new: unavailable_source_sha.clone() }).unwrap();
        assert!(matches!(spec_import::import(&importer, &unavailable_event).await, dlq::HandlerOutcome::Handled));
        let (_, unavailable_session) = post_json_as(&app, Some(&auth), &sessions, serde_json::json!({
            "mode":"explore", "client_key":format!("{change_id}:ai-product-lifecycle:git-discovery-unavailable"), "spec_sha":unavailable_source_sha,
        })).await;
        let unavailable_request = serde_json::json!({
            "process_slug":"ai-product-lifecycle", "idempotency_key":"git-discovery-unavailable",
            "session_id":unavailable_session["id"], "source_sha":unavailable_source_sha,
            "instruction":"Investigate the pinned Git specification for this change.",
        });
        let (before_unavailable_execution, before_unavailable_task, before_unavailable_outbox): (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM product_process_execution WHERE repo_id = $1 AND idempotency_key = 'git-discovery-unavailable'), \
                    (SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title = 'Explore Git Discovery: problem' AND product_process_execution_id IN (SELECT id FROM product_process_execution WHERE idempotency_key = 'git-discovery-unavailable')), \
                    (SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND payload->>'task_id' IN (SELECT id::text FROM agent_task WHERE product_process_execution_id IN (SELECT id FROM product_process_execution WHERE idempotency_key = 'git-discovery-unavailable'))) ",
        ).bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
        let (unavailable_status, unavailable_body) = post_json_as(&app, Some(&auth), &endpoint, unavailable_request).await;
        assert_eq!(unavailable_status, StatusCode::CONFLICT, "an unavailable current profile must block before Start writes: {unavailable_body}");
        let (after_unavailable_execution, after_unavailable_task, after_unavailable_outbox): (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM product_process_execution WHERE repo_id = $1 AND idempotency_key = 'git-discovery-unavailable'), \
                    (SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title = 'Explore Git Discovery: problem' AND product_process_execution_id IN (SELECT id FROM product_process_execution WHERE idempotency_key = 'git-discovery-unavailable')), \
                    (SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND payload->>'task_id' IN (SELECT id::text FROM agent_task WHERE product_process_execution_id IN (SELECT id FROM product_process_execution WHERE idempotency_key = 'git-discovery-unavailable'))) ",
        ).bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!((after_unavailable_execution, after_unavailable_task, after_unavailable_outbox),
            (before_unavailable_execution, before_unavailable_task, before_unavailable_outbox), "an unavailable profile must leave no execution, task, or outbox event");
    }

    #[tokio::test]
    async fn product_process_start_is_idempotent_and_keeps_the_published_version() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (repo_id, bare_path) = create_test_repo(&state, &format!("product-process-start-{}", Uuid::new_v4())).await;
        // The tests below build their own bindings on the schema-1 text of the document; the checked-in one is schema 2 now.
        let process_text = observation_variant_of(include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml"));
        let process = process_text.as_str();
        let work = tempfile::tempdir().unwrap();
        let work_path = work.path().to_string_lossy().to_string();
        run_git(&["init", "--initial-branch=main"], &work_path).await;
        run_git(&["config", "user.email", "product-process@example.test"], &work_path).await;
        run_git(&["config", "user.name", "Product Process Test"], &work_path).await;
        let process_path = work.path().join("openspec/processes/ai-product-lifecycle.yaml");
        std::fs::create_dir_all(process_path.parent().unwrap()).unwrap();
        std::fs::write(&process_path, process).unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "publish product process"], &work_path).await;
        run_git(&["push", bare_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let source_sha = rev_parse(&work_path, "HEAD").await;
        let importer = spec_import::SpecImportDeps {
            git_backend: state.git_backend.clone(),
            system_repositories: state.system_repositories.clone(),
            metadata: state.metadata.clone(),
            model_catalog: state.model_catalog.clone(),
            store: (*state.spec).clone(),
        };
        let first_import = serde_json::to_vec(&events::RepositoryUpdated {
            repo: repo_id.to_string(),
            r#ref: "refs/heads/main".into(),
            old: "0".repeat(40),
            new: source_sha.clone(),
        })
        .unwrap();
        assert!(matches!(spec_import::import(&importer, &first_import).await, dlq::HandlerOutcome::Handled));
        let projected = state.spec.get_process_definitions(repo_id).await.unwrap();
        let first_content_sha = projected[0].content_sha.clone();
        let change = state.spec.ensure_operations_change(repo_id).await.unwrap();

        let auth = authenticated_as(&state.db_pool, "alice").await;
        let mcp_pat = auth::pat::create(&state.db_pool, "alice", "product process MCP test", None).await.unwrap();
        let mcp_bearer = format!("Bearer {}", mcp_pat.token);
        let app = build_app(state.clone());
        let endpoint = format!("/repos/{}/changes/{}/product-process-executions", repo_id.as_uuid(), change.id);
        let request = serde_json::json!({"process_slug": "ai-product-lifecycle", "idempotency_key": "start-process-once"});
        let (status, first) = post_json_as(&app, Some(&auth), &endpoint, request.clone()).await;

        assert_eq!(status, StatusCode::CREATED, "the real process document should start for its repository change: {first}");
        assert_eq!(first["repo_id"], repo_id.as_uuid().to_string());
        assert_eq!(first["repository_change_id"], change.id.to_string());
        assert_eq!(first["definition_sha"], source_sha);
        assert_eq!(first["content_sha"], first_content_sha);

        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, description, author_subject, repository_change_id) VALUES ($1,$2,'execution-scoped task','test safe-boundary ownership','alice',$3)")
            .bind(task_id).bind(repo_id.as_uuid()).bind(change.id).execute(&state.db_pool).await.unwrap();
        let attach_url = format!("/repos/{}/tasks/{task_id}/product-process-execution", repo_id.as_uuid());
        let (attach_status, attached) = post_json_as(&app, Some(&auth), &attach_url, serde_json::json!({"execution_id":first["id"]})).await;
        assert_eq!(attach_status, StatusCode::OK, "the task must be explicitly owned by this execution: {attached}");
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, started_at) VALUES ($1,$2,$3,$4,'alice','human','focused-test','running',now())")
            .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(change.id).execute(&state.db_pool).await.unwrap();

        let pause_endpoint = format!("{endpoint}/{}/commands", first["id"].as_str().unwrap());
        let (pause_status, pausing) = post_json_as(
            &app,
            Some(&auth),
            &pause_endpoint,
            serde_json::json!({
                "action": "pause",
                "idempotency_key": "pause-process-once",
                "expected_revision": 0,
                "reason": "operator requested pause",
            }),
        )
        .await;
        assert_eq!(pause_status, StatusCode::ACCEPTED, "pause must be accepted durably before the controller confirms a safe boundary: {pausing}");
        assert_eq!(pausing["status"], "pausing");
        assert_eq!(pausing["revision"], 1);
        let (pause_retry_status, pause_retry) = post_json_as(
            &app, Some(&auth), &pause_endpoint,
            serde_json::json!({"action":"pause","idempotency_key":"pause-process-once","expected_revision":0,"reason":"operator requested pause"}),
        ).await;
        assert_eq!(pause_retry_status, StatusCode::ACCEPTED);
        assert_eq!(pause_retry["history"].as_array().unwrap().len(), 1, "an idempotent command retry must not append a duplicate event");
        let confirm_endpoint = format!("/repos/{}/product-process-executions/{}/pause-confirmation", repo_id.as_uuid(), first["id"].as_str().unwrap());
        let (confirm_status, confirmed) = post_json_as(&app, Some(&auth), &confirm_endpoint, serde_json::json!({})).await;
        assert_eq!(confirm_status, StatusCode::ACCEPTED, "a running task owned by this execution prevents premature pause confirmation: {confirmed}");
        assert_eq!(confirmed["confirmed"], false);
        sqlx::query("UPDATE agent_run SET status = 'completed', finished_at = now() WHERE id = $1").bind(run_id).execute(&state.db_pool).await.unwrap();
        let leased_intent_id = Uuid::new_v4();
        sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, selection_explanation, lease_owner, lease_expires_at) VALUES ($1,$2,$3,$4,$4,'pause-test',1,1,'pending','{}',$5,now() + interval '2 minutes')")
            .bind(leased_intent_id).bind(repo_id.as_uuid()).bind(task_id).bind(format!("pause-lease-{leased_intent_id}")).bind(Uuid::new_v4()).execute(&state.db_pool).await.unwrap();
        let (confirm_status, confirmed) = post_json_as(&app, Some(&auth), &confirm_endpoint, serde_json::json!({})).await;
        assert_eq!(confirm_status, StatusCode::ACCEPTED, "pause must wait for a controller reservation acquired before pause was requested: {confirmed}");
        assert_eq!(confirmed["confirmed"], false);
        sqlx::query("UPDATE managed_job_intent SET lease_owner = NULL, lease_expires_at = NULL WHERE id = $1").bind(leased_intent_id).execute(&state.db_pool).await.unwrap();
        let (confirm_status, confirmed) = post_json_as(&app, Some(&auth), &confirm_endpoint, serde_json::json!({})).await;
        assert_eq!(confirm_status, StatusCode::OK, "the controller may confirm pause once associated work has reached a safe boundary: {confirmed}");
        let (held_status, held) = post_json_as(
            &app,
            Some(&auth),
            &format!("/repos/{}/managed-job-intents", repo_id.as_uuid()),
            serde_json::json!({
                "dedup_key": format!("managed:{}:{}", repo_id, task_id),
                "task_id": task_id,
                "profile_id": "paused-profile",
                "profile_version": 1,
                "selection_explanation": {"selected":{"profile_id":"paused-profile","profile_version":1}},
            }),
        ).await;
        assert_eq!(held_status, StatusCode::CONFLICT, "a paused execution must reject a racing managed reservation: {held}");
        let (resume_status, resumed) = post_json_as(&app, Some(&auth), &pause_endpoint, serde_json::json!({"action":"resume","idempotency_key":"resume-process-once","expected_revision":2,"reason":"operator resumed work"})).await;
        assert_eq!(resume_status, StatusCode::OK, "resume must preserve the pinned process while reopening dispatch: {resumed}");
        assert_eq!(resumed["status"], "active");
        assert_eq!(resumed["definition_sha"], source_sha);
        assert_eq!(resumed["history"].as_array().unwrap().len(), 3);
        assert!(resumed["delivery_stages"].as_array().unwrap().iter().any(|stage| stage["tasks"].as_array().unwrap().iter().any(|task| task["id"] == task_id.to_string())), "only explicitly associated tasks should appear in this execution projection");

        let cancelling_run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, started_at) VALUES ($1,$2,$3,$4,'alice','human','focused-cancel-test','running',now())")
            .bind(cancelling_run_id).bind(repo_id.as_uuid()).bind(task_id).bind(change.id).execute(&state.db_pool).await.unwrap();
        let cancelling_intent_id = Uuid::new_v4();
        let cancelling_operation_key = format!("cancel-test:{cancelling_intent_id}");
        sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state) VALUES ($1,$2,$3,$4,$5,'cancel-test',1,$6,'job_created')")
            .bind(cancelling_intent_id).bind(repo_id.as_uuid()).bind(task_id).bind(format!("cancel-test:{cancelling_intent_id}")).bind(&cancelling_operation_key).bind(cancelling_run_id).execute(&state.db_pool).await.unwrap();
        let foreign_task_id = Uuid::new_v4();
        let foreign_run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, description, author_subject, repository_change_id) VALUES ($1,$2,'foreign execution task','must not be cancelled',$3,$4)")
            .bind(foreign_task_id).bind(repo_id.as_uuid()).bind("alice").bind(change.id).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, started_at) VALUES ($1,$2,$3,$4,'alice','human','foreign-cancel-test','running',now())")
            .bind(foreign_run_id).bind(repo_id.as_uuid()).bind(foreign_task_id).bind(change.id).execute(&state.db_pool).await.unwrap();
        let (cancel_status, cancelling) = post_json_as(&app, Some(&auth), &pause_endpoint, serde_json::json!({"action":"cancel","idempotency_key":"cancel-process-once","expected_revision":3,"reason":"operator cancelled this execution"})).await;
        assert_eq!(cancel_status, StatusCode::ACCEPTED, "cancel must first become a durable cancellation request: {cancelling}");
        assert_eq!(cancelling["status"], "cancelling");
        assert!(!state.spec.list_product_process_cancellation_work().await.unwrap().is_empty());
        let (cancellation_work_status, cancellation_work) = get_json_as(&app, Some(&auth), "/product-process-executions/cancelling-work").await;
        assert_eq!(cancellation_work_status, StatusCode::OK, "controller cancellation work must be readable: {cancellation_work}");
        assert!(cancellation_work.as_array().unwrap().iter().any(|work| work["operation_key"] == cancelling_operation_key && work["run_id"] == cancelling_run_id.to_string()), "only durable work associated with this execution is offered to the controller: {cancellation_work}");
        let cancellation_confirmation = format!("/repos/{}/product-process-executions/{}/cancellation-confirmation", repo_id.as_uuid(), first["id"].as_str().unwrap());
        let (cancel_confirm_status, cancel_confirmed) = post_json_as(&app, Some(&auth), &cancellation_confirmation, serde_json::json!({})).await;
        assert_eq!(cancel_confirm_status, StatusCode::ACCEPTED, "a live run owned by the execution keeps cancellation pending: {cancel_confirmed}");
        assert_eq!(cancel_confirmed["confirmed"], false);
        sqlx::query("UPDATE agent_run SET status = 'cancelled', finished_at = now() WHERE id = $1").bind(cancelling_run_id).execute(&state.db_pool).await.unwrap();
        let (cancel_confirm_status, cancelled) = post_json_as(&app, Some(&auth), &cancellation_confirmation, serde_json::json!({})).await;
        assert_eq!(cancel_confirm_status, StatusCode::OK, "cancellation completes only after owned work is terminal: {cancelled}");
        assert_eq!(cancelled["confirmed"], true);
        let execution_after_cancel = state.spec.list_product_process_executions(repo_id, change.id).await.unwrap().into_iter().find(|execution| execution.id.to_string() == first["id"].as_str().unwrap()).unwrap();
        assert_eq!(execution_after_cancel.status, "cancelled");
        let foreign_status: String = sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1").bind(foreign_run_id).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(foreign_status, "running", "cancelling one execution must not stop an unrelated run from the same change");

        let newer_process = process.replace("name: Жизненный цикл AI-продукта", "name: Новая публикация продуктового процесса");
        std::fs::write(&process_path, newer_process).unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "republish product process"], &work_path).await;
        run_git(&["push", bare_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let newer_source_sha = rev_parse(&work_path, "HEAD").await;
        let second_import = serde_json::to_vec(&events::RepositoryUpdated {
            repo: repo_id.to_string(),
            r#ref: "refs/heads/main".into(),
            old: source_sha.clone(),
            new: newer_source_sha.clone(),
        })
        .unwrap();
        assert!(matches!(spec_import::import(&importer, &second_import).await, dlq::HandlerOutcome::Handled));
        let republished = state.spec.get_process_definitions(repo_id).await.unwrap();
        let newer_content_sha = republished[0].content_sha.clone();

        let (retry_status, retry) = post_json_as(&app, Some(&auth), &endpoint, request.clone()).await;
        assert_eq!(retry_status, StatusCode::OK, "repeating a launch key must return its original execution: {retry}");
        assert_eq!(retry["id"], first["id"]);
        assert_eq!(retry["delivery_stages"].as_array().unwrap().len(), 7, "an idempotent retry returns the same persisted Delivery projection");
        assert_eq!(retry["definition_sha"], source_sha, "publishing a new definition must not retarget an existing execution");
        assert_eq!(retry["content_sha"], first_content_sha);

        let (next_status, next) = post_json_as(
            &app,
            Some(&auth),
            &endpoint,
            serde_json::json!({"process_slug": "ai-product-lifecycle", "idempotency_key": "start-process-next"}),
        )
        .await;
        assert_eq!(next_status, StatusCode::CREATED, "a fresh launch must use the current published version: {next}");
        assert_ne!(next["id"], first["id"]);
        assert_eq!(next["definition_sha"], newer_source_sha);
        assert_eq!(next["content_sha"], newer_content_sha);

        let (list_status, listed) = get_json_as(&app, Some(&auth), &endpoint).await;
        assert_eq!(list_status, StatusCode::OK);
        assert_eq!(listed.as_array().unwrap().len(), 2);

        let mcp_session = mcp_initialize(&app).await;
        let mcp_args = serde_json::json!({
            "repo_id": repo_id.as_uuid(),
            "repository_change_id": change.id,
            "process_slug": "ai-product-lifecycle",
            "idempotency_key": "mcp-process-start-once",
        });
        let mcp_first = mcp_call_tool(&app, &mcp_session, Some(&mcp_bearer), "start_product_process_execution", mcp_args.clone()).await;
        let mcp_execution = &mcp_first["result"]["structuredContent"]["execution"];
        assert!(!mcp_execution.is_null(), "MCP should expose the durable execution: {mcp_first}");
        assert_eq!(mcp_execution["definition_sha"], newer_source_sha);
        assert_eq!(mcp_execution["execution_mode"], "observation", "v1 snapshots remain explicitly observational over MCP");
        assert_eq!(mcp_first["result"]["structuredContent"]["created"], true);
        let mcp_retry = mcp_call_tool(&app, &mcp_session, Some(&mcp_bearer), "start_product_process_execution", mcp_args).await;
        assert_eq!(mcp_retry["result"]["structuredContent"]["execution"]["id"], mcp_execution["id"]);
        assert_eq!(mcp_retry["result"]["structuredContent"]["created"], false);
        let mcp_list = mcp_call_tool(
            &app,
            &mcp_session,
            Some(&mcp_bearer),
            "list_product_process_executions",
            serde_json::json!({"repo_id": repo_id.as_uuid(), "repository_change_id": change.id}),
        )
        .await;
        assert!(mcp_list["result"]["structuredContent"]["executions"]
            .as_array().unwrap().iter().all(|execution| execution["execution_mode"] == "observation"),
            "every pinned v1 execution must remain observational after a later publication: {mcp_list}");
        assert_eq!(mcp_list["result"]["structuredContent"]["executions"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn product_process_review_migration_is_registered() {
        let migrations = test_support::registered_changelog_filenames();
        assert!(migrations.iter().any(|name| name == "0181-product-process-review-history.sql"),
            "the production migration path must include review/rework history");
        assert!(migrations.iter().any(|name| name == "0205-product-process-human-hook-outbox.sql"),
            "the production migration path must include durable human hook dispatch");
        assert!(migrations.iter().any(|name| name == "0214-product-process-human-hook-operations-trace.sql"),
            "the production migration path must include operations-trace-compatible human hook dispatch");
    }

    #[tokio::test]
    async fn product_process_delivery_stages_are_shared_by_rest_and_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (repo_id, bare_path) = create_test_repo(&state, &format!("product-process-delivery-{}", Uuid::new_v4())).await;
        // The tests below build their own bindings on the schema-1 text of the document; the checked-in one is schema 2 now.
        let process_text = observation_variant_of(include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml"));
        let process = process_text.as_str();
        let work = tempfile::tempdir().unwrap();
        let work_path = work.path().to_string_lossy().to_string();
        run_git(&["init", "--initial-branch=main"], &work_path).await;
        run_git(&["config", "user.email", "product-process@example.test"], &work_path).await;
        run_git(&["config", "user.name", "Product Process Test"], &work_path).await;
        let process_path = work.path().join("openspec/processes/ai-product-lifecycle.yaml");
        std::fs::create_dir_all(process_path.parent().unwrap()).unwrap();
        std::fs::write(&process_path, process).unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "publish product process"], &work_path).await;
        run_git(&["push", bare_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let source_sha = rev_parse(&work_path, "HEAD").await;
        let importer = spec_import::SpecImportDeps {
            git_backend: state.git_backend.clone(),
            system_repositories: state.system_repositories.clone(),
            metadata: state.metadata.clone(),
            model_catalog: state.model_catalog.clone(),
            store: (*state.spec).clone(),
        };
        let import = serde_json::to_vec(&events::RepositoryUpdated {
            repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: "0".repeat(40), new: source_sha.clone(),
        }).unwrap();
        assert!(matches!(spec_import::import(&importer, &import).await, dlq::HandlerOutcome::Handled));
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Lifecycle Test", common::OrgSlug::new(format!("lifecycle_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE spec_source SET system_id = $2, scope = 'SYSTEM' WHERE repo_id = $1")
            .bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'lifecycle-projection', $4)")
            .bind(spec_change_id).bind(org_id.as_uuid()).bind(repo_id.as_uuid()).bind(&source_sha).execute(&state.db_pool).await.unwrap();
        let change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', 'agent/lifecycle-proposal', 'Lifecycle proposal', 'alice', 'merged')")
            .bind(proposal_mr).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        let plan_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_execution_plan (id, spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, $3, 'intent-sha', 'spec-sha', 'proposal-sha')")
            .bind(plan_id).bind(spec_change_id).bind(proposal_mr).execute(&state.db_pool).await.unwrap();
        let lease_id = Uuid::new_v4();
        sqlx::query("INSERT INTO environment_verification_lease (id, repo_id, scope_key, holder_change, fencing_epoch, status, deadline_at) VALUES ($1, $2, 'lifecycle-test-dev', 'lifecycle-projection', 1, 'released', now() + interval '1 hour')")
            .bind(lease_id).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        let auth = authenticated_as(&state.db_pool, "alice").await;
        let mcp_pat = auth::pat::create(&state.db_pool, "alice", "product process delivery MCP test", None).await.unwrap();
        let mcp_bearer = format!("Bearer {}", mcp_pat.token);
        let app = build_app(state.clone());
        let endpoint = format!("/repos/{}/changes/{}/product-process-executions", repo_id.as_uuid(), change_id);
        let (start_status, started) = post_json_as(&app, Some(&auth), &endpoint, serde_json::json!({
            "process_slug": "ai-product-lifecycle", "idempotency_key": "delivery-projection"
        })).await;
        assert_eq!(start_status, StatusCode::CREATED, "the imported process should start: {started}");

        let process_v2 = process
            .replacen("schema_version: 1", "schema_version: 2\nexecution_mode: controller_driven", 1)
            .replacen(
                "    role: reader\n",
                "    role: reader\n    before_skills:\n      - skillset: research\n        version: 3\n    agent:\n      profile_id: discovery\n      profile_version: 4\n      backend: external\n",
                1,
            );
        let parsed_v2 = spec::parse_product_process("ai-product-lifecycle", &process_v2).unwrap();
        state.spec.replace_process_definitions(repo_id, &source_sha, &[parsed_v2]).await.unwrap();

        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'Lifecycle implementation', 'alice', 'open', $3)")
            .bind(task_id).bind(repo_id.as_uuid()).bind(change_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2 WHERE id = $1")
            .bind(task_id).bind(started["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()).unwrap())
            .execute(&state.db_pool).await.unwrap();
        let parent_run_id = Uuid::new_v4();
        let child_run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, outcome, summary) VALUES ($1, $2, $3, $4, 'alice', 'agent', 'test', 'failed', 'retryable', 'parent attempt')")
            .bind(parent_run_id).bind(repo_id.as_uuid()).bind(task_id).bind(change_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, status, outcome, summary) VALUES ($1, $2, $3, $4, $5, 'alice', 'agent', 'test', 'completed', 'implemented', 'child attempt')")
            .bind(child_run_id).bind(repo_id.as_uuid()).bind(task_id).bind(change_id).bind(parent_run_id).execute(&state.db_pool).await.unwrap();
        let checkpoint_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_checkpoint (id, run_id, task_id, schema_version, state, manifest, manifest_hash) VALUES ($1, $2, $3, 1, 'PUBLISHED', '{}'::jsonb, 'manifest-sha')")
            .bind(checkpoint_id).bind(child_run_id).bind(task_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET status = 'done', completed_at = now() WHERE id = $1").bind(task_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'alice', 'agent', 'propose_file_change', 'agent/lifecycle-test', $2, $3, $4)")
            .bind(repo_id.as_uuid()).bind(change_id).bind(task_id).bind(&source_sha).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO mr_status_check (repo_id, sha, context, status, conclusion, target_url) VALUES ($1, $2, 'ci/lifecycle', 'completed', 'success', 'https://checks.example/lifecycle')")
            .bind(repo_id.as_uuid()).bind(&source_sha).execute(&state.db_pool).await.unwrap();
        let versions = serde_json::json!({"code_sha": source_sha.clone()});
        sqlx::query("INSERT INTO dev_verification_session (execution_plan_id, repo_id, environment, lease_id, operation_id, desired_parameters, desired_versions, actual_versions, status, evidence) VALUES ($1, $2, 'dev', $3, 'lifecycle-projection', '{}'::jsonb, $4, $4, 'succeeded', '{\"deployment\":\"verified\"}'::jsonb)")
            .bind(plan_id).bind(repo_id.as_uuid()).bind(lease_id).bind(&versions).execute(&state.db_pool).await.unwrap();

        let (rest_status, rest) = get_json_as(&app, Some(&auth), &endpoint).await;
        assert_eq!(rest_status, StatusCode::OK, "unexpected REST response: {rest}");
        let delivery_stages = rest[0]["delivery_stages"].as_array().expect("REST should include persisted Delivery stages");
        assert_eq!(delivery_stages.len(), 7, "all Delivery adapters in the pinned definition are represented");
        let coding = delivery_stages.iter().find(|stage| stage["adapter"] == "managed_coding_chain").unwrap();
        assert_eq!(coding["state"], "unknown", "terminal attempts without linked MR evidence must not appear green");
        assert_eq!(coding["attempts"].as_array().unwrap().len(), 2);
        assert_eq!(coding["attempts"][1]["parent_run_id"], parent_run_id.to_string());
        assert_eq!(coding["checkpoints"][0]["id"], checkpoint_id.to_string());
        assert_eq!(coding["artifacts"][0]["commit_sha"], source_sha);
        let checks = delivery_stages.iter().find(|stage| stage["adapter"] == "checks").unwrap();
        assert_eq!(checks["state"], "succeeded");
        assert_eq!(checks["checks"][0]["sha"], source_sha);
        let dev = delivery_stages.iter().find(|stage| stage["adapter"] == "dev_verification").unwrap();
        assert_eq!(dev["state"], "succeeded");
        assert_eq!(dev["dev_verifications"][0]["desired_versions"], versions);
        assert_eq!(dev["dev_verifications"][0]["actual_versions"], versions);
        assert!(dev["visits"].as_array().unwrap().iter().any(|visit| visit["source_kind"] == "dev_verification"));
        // Another execution of the same change must not inherit this execution's work.
        let (other_status, _) = post_json_as(&app, Some(&auth), &endpoint, serde_json::json!({
            "process_slug": "ai-product-lifecycle", "idempotency_key": "delivery-other-execution"
        })).await;
        assert_eq!(other_status, StatusCode::CONFLICT, "controller-driven Start cannot silently create an unbound execution");
        // This test inspects the read projection of historical v2 data. Seed its
        // pinned row directly; dispatch behavior is exercised by Git Discovery Start.
        let other_id: Uuid = sqlx::query_scalar(
            "INSERT INTO product_process_execution
                (id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version,
                 definition, current_stage_id, idempotency_key, started_by)
             SELECT $1,$2,$3,slug,source_sha,content_sha,schema_version,document,'problem',$4,'alice'
               FROM spec_process_definition WHERE repo_id = $2 AND slug = 'ai-product-lifecycle' RETURNING id",
        ).bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(change_id).bind("delivery-other-execution")
            .fetch_one(&state.db_pool).await.unwrap();
        let (_, listed_after_seed) = get_json_as(&app, Some(&auth), &endpoint).await;
        let other = listed_after_seed.as_array().unwrap().iter().find(|execution| execution["id"] == other_id.to_string()).unwrap().clone();
        let other_task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1,$2,'Other execution task','alice',$3)")
            .bind(other_task_id).bind(repo_id.as_uuid()).bind(change_id).execute(&state.db_pool).await.unwrap();
        // Publish a real second Git revision, with a failing check owned by that other task.
        std::fs::write(work.path().join("other-execution.txt"), "Other execution artifact\n").unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "publish other execution artifact"], &work_path).await;
        let other_sha = rev_parse(&work_path, "HEAD").await;
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1,'alice','agent','propose_file_change','agent/other-execution',$2,$3,$4)")
            .bind(repo_id.as_uuid()).bind(change_id).bind(other_task_id).bind(&other_sha).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO mr_status_check (repo_id, sha, context, status, conclusion) VALUES ($1,$2,'ci/other-execution','completed','failure')")
            .bind(repo_id.as_uuid()).bind(&other_sha).execute(&state.db_pool).await.unwrap();
        let (_, before_link) = get_json_as(&app, Some(&auth), &endpoint).await;
        let owned = before_link.as_array().unwrap().iter().find(|e| e["id"] == started["id"]).unwrap();
        let empty = before_link.as_array().unwrap().iter().find(|e| e["id"] == other["id"]).unwrap();
        let owned_checks = owned["delivery_stages"].as_array().unwrap().iter().find(|s| s["adapter"] == "checks").unwrap();
        let empty_plan = empty["delivery_stages"].as_array().unwrap().iter().find(|s| s["adapter"] == "task_plan").unwrap();
        assert_eq!((owned_checks["state"].as_str(), empty_plan["state"].as_str()),
            (Some("succeeded"), Some("not_started")), "unlinked same-change work cannot affect execution state: {before_link}");
        let linking_session = mcp_initialize(&app).await;
        let linked = mcp_call_tool(&app, &linking_session, Some(&mcp_bearer), "link_task_to_product_process_execution", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "task_id": other_task_id, "execution_id": other["id"]
        })).await;
        assert!(linked["error"].is_null() && linked["result"]["isError"] != true, "{linked}");
        let (_, after_link) = get_json_as(&app, Some(&auth), &endpoint).await;
        let other_projection = after_link.as_array().unwrap().iter().find(|e| e["id"] == other["id"]).unwrap();
        let other_checks = other_projection["delivery_stages"].as_array().unwrap().iter().find(|s| s["adapter"] == "checks").unwrap();
        assert_eq!(other_checks["state"], "failed", "linking existing work must synchronize its durable visits");
        assert_eq!(other_checks["checks"][0]["sha"], other_sha);
        let (_, rest) = get_json_as(&app, Some(&auth), &endpoint).await;
        let visit_count: i64 = sqlx::query_scalar("SELECT count(*) FROM product_process_stage_visit WHERE execution_id = $1")
            .bind(started["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()).unwrap())
            .fetch_one(&state.db_pool).await.unwrap();

        let mcp_session = mcp_initialize(&app).await;
        let mcp = mcp_call_tool(&app, &mcp_session, Some(&mcp_bearer), "list_product_process_executions", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "repository_change_id": change_id
        })).await;
        assert_eq!(mcp["result"]["structuredContent"]["executions"][0]["delivery_stages"], rest[0]["delivery_stages"]);
        let mcp_executions = mcp["result"]["structuredContent"]["executions"].as_array().unwrap();
        let legacy = mcp_executions.iter().find(|execution| execution["id"] == started["id"]).unwrap();
        let current = mcp_executions.iter().find(|execution| execution["id"] == other["id"]).unwrap();
        assert_eq!(legacy["execution_mode"], "observation", "a pinned v1 execution keeps its original mode after v2 is published");
        assert_eq!(current["execution_mode"], "controller_driven");
        assert_eq!(current["definition"]["stages"][0]["role"], "reader");
        assert_eq!(current["definition"]["stages"][0]["agent"]["profile_id"], "discovery");
        assert_eq!(current["definition"]["stages"][0]["agent"]["backend"], "external");
        assert_eq!(current["definition"]["stages"][0]["before_skills"][0]["skillset"], "research");
        let (rest_again_status, _) = get_json_as(&app, Some(&auth), &endpoint).await;
        assert_eq!(rest_again_status, StatusCode::OK);
        let visit_count_after_reads: i64 = sqlx::query_scalar("SELECT count(*) FROM product_process_stage_visit WHERE execution_id = $1")
            .bind(started["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()).unwrap())
            .fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(visit_count, visit_count_after_reads, "REST and MCP reads must not append stage visits");

        let review_mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', 'agent/lifecycle-review', 'Lifecycle review', 'alice', 'open')")
            .bind(review_mr_id).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1")
            .bind(task_id).bind(review_mr_id).execute(&state.db_pool).await.unwrap();
        let (_, discovery_session) = post_json_as(&app, Some(&auth), &format!("/repos/{}/conversations", repo_id.as_uuid()),
            serde_json::json!({"intent_sha": source_sha, "spec_sha": source_sha})).await;
        let discovery_session_id = discovery_session["id"].as_str().unwrap();
        let discovery_event_id = Uuid::new_v4();
        sqlx::query("INSERT INTO conversation_event (id, session_id, sequence, client_event_id, kind, actor_subject, payload) VALUES ($1,$2,1,'baseline-discovery','message','alice','{}')")
            .bind(discovery_event_id).bind(Uuid::parse_str(discovery_session_id).unwrap()).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE conversation_session SET next_sequence = 2 WHERE id = $1")
            .bind(Uuid::parse_str(discovery_session_id).unwrap()).execute(&state.db_pool).await.unwrap();
        let discovery_endpoint = format!("/repos/{}/changes/{change_id}/product-process-executions/{}/discovery-results", repo_id.as_uuid(), started["id"].as_str().unwrap());
        let (baseline_status, baseline) = post_json_as(&app, Some(&auth), &discovery_endpoint, serde_json::json!({
            "stage_id":"hypothesis", "output":"validated_hypothesis", "outcome":"positive", "summary":"Baseline Discovery before human rework.",
            "intent_sha":source_sha, "spec_sha":source_sha,
            "sources":[{"kind":"conversation_event", "session_id":discovery_session_id, "event_id":discovery_event_id},
                       {"kind":"git_document", "sha":source_sha, "path":"openspec/processes/ai-product-lifecycle.yaml"}]
        })).await;
        assert_eq!(baseline_status, StatusCode::CREATED, "{baseline}");
        let review_endpoint = format!("/repos/{}/merge-requests/{review_mr_id}/reviews", repo_id.as_uuid());
        let (review_status, review) = post_json_as(&app, Some(&auth), &review_endpoint, serde_json::json!({"state":"changes_requested"})).await;
        assert_eq!(review_status, StatusCode::OK, "the existing MR review route must accept the human decision: {review}");
        let (projection_status, projected) = get_json_as(&app, Some(&auth), &endpoint).await;
        assert_eq!(projection_status, StatusCode::OK);
        let stages = projected[0]["delivery_stages"].as_array().unwrap();
        let review_stage = stages.iter().find(|stage| stage["stage_id"] == "review").unwrap();
        assert_eq!(review_stage["state"], "waiting", "changes_requested must remain visible as a human rework decision");
        let review_visit = review_stage["visits"].as_array().unwrap().last().unwrap();
        assert_eq!(review_visit["source_kind"], "mr_review");
        assert_eq!(review_visit["source_ref"], review_mr_id.to_string());
        assert!(review_visit["reason"].as_str().unwrap().contains(&review["id"].as_str().unwrap().to_string()));
        assert!(review_visit["reason"].as_str().unwrap().contains("requested specification rework by alice"));
        let specification = stages.iter().find(|stage| stage["stage_id"] == "specification").unwrap();
        let rework_visit = specification["visits"].as_array().unwrap().last().unwrap();
        assert_eq!(rework_visit["visit_number"], 2, "the pinned specification_rework transition must create a new specification visit");
        assert_eq!(rework_visit["event_type"], "entered");
        assert_eq!(rework_visit["state"], "running");
        assert_eq!(rework_visit["source_kind"], "mr_review");
        assert_eq!(rework_visit["source_ref"], review_mr_id.to_string());
        assert!(rework_visit["reason"].as_str().unwrap().contains(&review["id"].as_str().unwrap().to_string()));
        assert!(rework_visit["reason"].as_str().unwrap().contains("requested specification rework by alice"));
        assert!(rework_visit["reason"].as_str().unwrap().contains("human_decision: specification_rework"));

        // A later source write must preserve both the review and its specification gate.
        sqlx::query("UPDATE agent_task SET status = status WHERE id = $1")
            .bind(task_id).execute(&state.db_pool).await.unwrap();
        let (_, refreshed) = get_json_as(&app, Some(&auth), &endpoint).await;
        let refreshed_stages = refreshed[0]["delivery_stages"].as_array().unwrap();
        assert_eq!(refreshed_stages.iter().find(|s| s["stage_id"] == "review").unwrap()["state"], "waiting");
        assert_eq!(refreshed_stages.iter().find(|s| s["stage_id"] == "specification").unwrap()["state"], "running");
        let unrelated_stages = refreshed[1]["delivery_stages"].as_array().unwrap();
        assert_eq!(unrelated_stages.iter().find(|s| s["stage_id"] == "review").unwrap()["state"], "unknown",
            "human review belongs only to the execution that owns its MR");

        let execution_id = started["id"].as_str().unwrap();
        let command_endpoint = format!("/repos/{}/changes/{change_id}/product-process-executions/{execution_id}/commands", repo_id.as_uuid());
        let (pause_status, pausing) = post_json_as(&app, Some(&auth), &command_endpoint, serde_json::json!({
            "action": "pause", "idempotency_key": "pause-after-review-rework", "expected_revision": 0, "reason": "review requested specification rework"
        })).await;
        assert_eq!(pause_status, StatusCode::ACCEPTED, "the execution must durably pause before testing its resume gate: {pausing}");
        let confirmation_endpoint = format!("/repos/{}/product-process-executions/{execution_id}/pause-confirmation", repo_id.as_uuid());
        let (confirmation_status, confirmation) = post_json_as(&app, Some(&auth), &confirmation_endpoint, serde_json::json!({})).await;
        assert_eq!(confirmation_status, StatusCode::OK, "completed associated work permits pause confirmation: {confirmation}");
        let (resume_status, resume) = post_json_as(&app, Some(&auth), &command_endpoint, serde_json::json!({
            "action": "resume", "idempotency_key": "resume-before-spec-approval", "expected_revision": 2, "reason": "operator tried to resume before new approval"
        })).await;
        assert_eq!(resume_status, StatusCode::CONFLICT, "resume must not bypass the pinned specification rework gate: {resume}");
        assert!(resume.to_string().contains("new approved Discovery version"), "resume conflict must explain the unmet gate: {resume}");
        let (approved_status, approved_review) = post_json_as(&app, Some(&auth), &review_endpoint, serde_json::json!({"state":"approved"})).await;
        assert_eq!(approved_status, StatusCode::OK, "the same reviewer can update the canonical MR decision: {approved_review}");
        let (history_status, history_projection) = get_json_as(&app, Some(&auth), &endpoint).await;
        assert_eq!(history_status, StatusCode::OK);
        let review_history = history_projection[0]["delivery_stages"].as_array().unwrap().iter()
            .find(|stage| stage["stage_id"] == "review").unwrap()["visits"].as_array().unwrap();
        assert_eq!(review_history.len(), 3, "review resubmission must append history while the canonical review row is updated in place");
        assert!(review_history[1]["reason"].as_str().unwrap().contains("human_decision: specification_rework"));
        assert_eq!(review_history[2]["state"], "succeeded");
        assert!(review_history[2]["reason"].as_str().unwrap().contains(&approved_review["id"].as_str().unwrap().to_string()));
        let latest_specification = history_projection[0]["delivery_stages"].as_array().unwrap().iter()
            .find(|stage| stage["stage_id"] == "specification").unwrap();
        assert_eq!(latest_specification["state"], "running", "approving the delivery MR must not erase the specification rework gate");

        let (unchanged_approval_status, unchanged_approval) = post_json_as(&app, Some(&auth), &format!("/repos/{}/conversations/{discovery_session_id}/actions", repo_id.as_uuid()), serde_json::json!({
            "client_event_id":"approve-unchanged-discovery", "action":"approval", "intent_sha":source_sha, "spec_sha":source_sha
        })).await;
        assert_eq!(unchanged_approval_status, StatusCode::CREATED, "{unchanged_approval}");
        let (unchanged_resume_status, _) = post_json_as(&app, Some(&auth), &command_endpoint, serde_json::json!({
            "action":"resume", "idempotency_key":"resume-with-unchanged-version", "expected_revision":2, "reason":"old Discovery version was approved again"
        })).await;
        assert_eq!(unchanged_resume_status, StatusCode::CONFLICT, "approval of an unchanged Discovery version must not release rework");

        // Rework stays paused while its new Discovery version is linked and approved.
        std::fs::write(work.path().join("rework.md"), "Revised Discovery after human review.\n").unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "publish revised Discovery"], &work_path).await;
        run_git(&["push", bare_path.to_str().unwrap(), "HEAD:refs/heads/rework"], &work_path).await;
        let revised_sha = rev_parse(&work_path, "HEAD").await;
        sqlx::query("UPDATE conversation_session SET spec_sha = $2 WHERE id = $1")
            .bind(Uuid::parse_str(discovery_session_id).unwrap()).bind(&revised_sha).execute(&state.db_pool).await.unwrap();
        let (revised_status, revised) = post_json_as(&app, Some(&auth), &discovery_endpoint, serde_json::json!({
            "stage_id":"hypothesis", "output":"validated_hypothesis", "outcome":"positive", "summary":"New Discovery version addresses human rework.",
            "intent_sha":source_sha, "spec_sha":revised_sha,
            "sources":[{"kind":"conversation_event", "session_id":discovery_session_id, "event_id":discovery_event_id},
                       {"kind":"git_document", "sha":revised_sha, "path":"rework.md"}]
        })).await;
        assert_eq!(revised_status, StatusCode::CREATED, "paused execution must accept new Discovery without dispatch: {revised}");
        let (unapproved_status, _) = post_json_as(&app, Some(&auth), &command_endpoint, serde_json::json!({
            "action":"resume", "idempotency_key":"resume-with-unapproved-discovery", "expected_revision":2, "reason":"approval is still missing"
        })).await;
        assert_eq!(unapproved_status, StatusCode::CONFLICT, "a new version alone cannot satisfy the gate");
        let (approval_status, approval) = post_json_as(&app, Some(&auth), &format!("/repos/{}/conversations/{discovery_session_id}/actions", repo_id.as_uuid()), serde_json::json!({
            "client_event_id":"approve-revised-discovery", "action":"approval", "intent_sha":source_sha, "spec_sha":revised_sha
        })).await;
        assert_eq!(approval_status, StatusCode::CREATED, "{approval}");
        let (resumed_status, resumed) = post_json_as(&app, Some(&auth), &command_endpoint, serde_json::json!({
            "action":"resume", "idempotency_key":"resume-with-approved-discovery", "expected_revision":2, "reason":"new Discovery version has exact human approval"
        })).await;
        assert_eq!(resumed_status, StatusCode::OK, "exact human approval must release the rework gate: {resumed}");
        assert_eq!(resumed["status"], "active");

        // Exercise the actual rollback instructions with populated history in a transaction.
        // The transaction restores the schema before any other test can see the older functions.
        let mut tx = state.db_pool.begin().await.unwrap();
        let history_before: serde_json::Value = sqlx::query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(v) ORDER BY id), '[]'::jsonb) FROM product_process_stage_visit v")
            .fetch_one(&mut *tx).await.unwrap();
        let migration = include_str!("../../../../db/changelogs/0182-product-process-execution-observation.sql");
        let rollback = migration.lines().filter_map(|line| line.strip_prefix("--rollback ")).collect::<Vec<_>>().join("\n");
        assert!(!rollback.is_empty(), "the migration must declare its real rollback");
        sqlx::raw_sql(sqlx::AssertSqlSafe(rollback)).execute(&mut *tx).await.unwrap();
        let history_after: serde_json::Value = sqlx::query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(v) ORDER BY id), '[]'::jsonb) FROM product_process_stage_visit v")
            .fetch_one(&mut *tx).await.unwrap();
        assert_eq!(history_before, history_after, "rollback must preserve every durable visit");
        sqlx::raw_sql(sqlx::AssertSqlSafe(migration)).execute(&mut *tx).await.unwrap();
        let history_reapplied: serde_json::Value = sqlx::query_scalar("SELECT coalesce(jsonb_agg(to_jsonb(v) ORDER BY id), '[]'::jsonb) FROM product_process_stage_visit v")
            .fetch_one(&mut *tx).await.unwrap();
        assert_eq!(history_before, history_reapplied, "reapplying the migration must retain history without duplicate observations");
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn discovery_result_route_links_real_git_and_conversation_sources() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (repo_id, bare_path) = create_test_repo(&state, &format!("product-process-discovery-{}", Uuid::new_v4())).await;
        // The tests below build their own bindings on the schema-1 text of the document; the checked-in one is schema 2 now.
        let process_text = observation_variant_of(include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml"));
        let process = process_text.as_str();
        let work = tempfile::tempdir().unwrap();
        let work_path = work.path().to_string_lossy().to_string();
        run_git(&["init", "--initial-branch=main"], &work_path).await;
        run_git(&["config", "user.email", "product-process@example.test"], &work_path).await;
        run_git(&["config", "user.name", "Product Process Test"], &work_path).await;
        let process_path = work.path().join("openspec/processes/ai-product-lifecycle.yaml");
        std::fs::create_dir_all(process_path.parent().unwrap()).unwrap();
        std::fs::write(&process_path, process).unwrap();
        let research_path = work.path().join("openspec/research/problem.md");
        std::fs::create_dir_all(research_path.parent().unwrap()).unwrap();
        std::fs::write(&research_path, "# Observed problem\n\nResearch shows this hypothesis is not supported.\n").unwrap();
        run_git(&["add", "-A"], &work_path).await;
        run_git(&["commit", "-m", "publish product process and research"], &work_path).await;
        run_git(&["push", bare_path.to_str().unwrap(), "HEAD:refs/heads/main"], &work_path).await;
        let source_sha = rev_parse(&work_path, "HEAD").await;
        let importer = spec_import::SpecImportDeps {
            git_backend: state.git_backend.clone(),
            system_repositories: state.system_repositories.clone(),
            metadata: state.metadata.clone(),
            model_catalog: state.model_catalog.clone(),
            store: (*state.spec).clone(),
        };
        let import = serde_json::to_vec(&events::RepositoryUpdated {
            repo: repo_id.to_string(),
            r#ref: "refs/heads/main".into(),
            old: "0".repeat(40),
            new: source_sha.clone(),
        })
        .unwrap();
        assert!(matches!(spec_import::import(&importer, &import).await, dlq::HandlerOutcome::Handled));
        let projected = state.spec.get_process_definitions(repo_id).await.unwrap();
        assert_eq!(projected[0].source_sha, source_sha);
        let change = state.spec.ensure_operations_change(repo_id).await.unwrap();
        let (execution, created) = state.spec.start_product_process_execution(repo_id, change.id, "ai-product-lifecycle", "discovery-test", "alice").await.unwrap();
        assert!(created);

        let conversation_id = Uuid::new_v4();
        let event_id = Uuid::new_v4();
        sqlx::query("INSERT INTO conversation_session (id, repo_id, subject, title) VALUES ($1, $2, 'alice', 'Discovery evidence')")
            .bind(conversation_id).bind(repo_id.as_uuid()).execute(&state.db_pool).await.unwrap();
        sqlx::query("INSERT INTO conversation_event (id, session_id, sequence, client_event_id, kind, actor_subject, payload) VALUES ($1, $2, 1, 'discovery-event', 'message', 'alice', $3)")
            .bind(event_id).bind(conversation_id).bind(serde_json::json!({"text": "The proposed hypothesis is contradicted by the research."}))
            .execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE conversation_session SET intent_sha = '1111111111111111111111111111111111111111', spec_sha = '2222222222222222222222222222222222222222' WHERE id = $1")
            .bind(conversation_id).execute(&state.db_pool).await.unwrap();
        let auth = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);
        let endpoint = format!("/repos/{}/changes/{}/product-process-executions/{}/discovery-results", repo_id.as_uuid(), change.id, execution.id);
        let request = serde_json::json!({
            "stage_id": "hypothesis", "output": "validated_hypothesis", "outcome": "negative",
            "summary": "Evidence contradicts the hypothesis.",
            "reason": "Observed user behavior does not support the proposed need.",
            "intent_sha": "1111111111111111111111111111111111111111",
            "spec_sha": "2222222222222222222222222222222222222222",
            "sources": [
                {"kind": "git_document", "sha": source_sha, "path": "openspec/research/problem.md"},
                {"kind": "conversation_event", "session_id": conversation_id, "event_id": event_id}
            ]
        });
        let mut missing_source_request = request.clone();
        missing_source_request["sources"][0]["path"] = serde_json::Value::String("openspec/research/missing.md".into());
        let (missing_source_status, _) = post_json_as(&app, Some(&auth), &endpoint, missing_source_request).await;
        assert_eq!(missing_source_status, StatusCode::BAD_REQUEST, "unresolvable Git references must not be persisted");
        let mut mismatched_version_request = request.clone();
        mismatched_version_request["intent_sha"] = serde_json::Value::String("3333333333333333333333333333333333333333".into());
        let (mismatched_version_status, _) = post_json_as(&app, Some(&auth), &endpoint, mismatched_version_request).await;
        assert_eq!(mismatched_version_status, StatusCode::BAD_REQUEST, "intent/spec must match the linked durable conversation");
        let (status, result) = post_json_as(&app, Some(&auth), &endpoint, request).await;
        assert_eq!(status, StatusCode::CREATED, "the Discovery result should persist against the real execution: {result}");
        assert_eq!(result["execution_id"], execution.id.to_string());
        assert_eq!(result["outcome"], "negative");
        assert_eq!(result["sources"][0]["sha"], source_sha);
        assert_eq!(result["sources"][1]["event_id"], event_id.to_string());
        assert_eq!(result["intent_sha"], "1111111111111111111111111111111111111111");
        assert_eq!(result["spec_sha"], "2222222222222222222222222222222222222222");

        let (list_status, executions) = get_json_as(&app, Some(&auth), &format!("/repos/{}/changes/{}/product-process-executions", repo_id.as_uuid(), change.id)).await;
        assert_eq!(list_status, StatusCode::OK);
        assert_eq!(executions[0]["status"], "discovery_rejected");
        assert_eq!(executions[0]["current_stage_id"], "hypothesis");
        assert_eq!(executions[0]["discovery_results"][0]["id"], result["id"]);
        let (terminal_status, _) = post_json_as(&app, Some(&auth), &endpoint, serde_json::json!({
            "stage_id": "hypothesis", "output": "validated_hypothesis", "outcome": "positive",
            "summary": "A later result cannot reopen this Discovery.",
            "intent_sha": "1111111111111111111111111111111111111111",
            "spec_sha": "2222222222222222222222222222222222222222",
            "sources": [{"kind": "conversation_event", "session_id": conversation_id, "event_id": event_id}]
        })).await;
        assert_eq!(terminal_status, StatusCode::CONFLICT, "a negative result must keep the execution terminal before Delivery");
    }
