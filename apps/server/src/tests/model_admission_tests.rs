use super::*;

    /// model-deployment-token-budget task 2.1 (REQ-AOBS-005): a model request
    /// must have a durable admission before its caller can send it to the model.
    #[tokio::test]
    async fn managed_model_request_admission_is_durable_and_idempotent()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(
                org_id,
                None,
                "Admission Org",
                common::OrgSlug::new(format!("admission_{}", Uuid::new_v4().simple()))?,
            )
            .await?;
        bind_and_invalidate(
            &state,
            org_id,
            "admission-agent",
            metadata::Role::Developer,
            metadata::Effect::Allow,
        )
        .await;
        bind_and_invalidate(
            &state,
            org_id,
            "admission-agent-two",
            metadata::Role::Developer,
            metadata::Effect::Allow,
        )
        .await;
        let repo_id = create_repo_in_org(
            &state,
            org_id,
            &format!("admission-{}", Uuid::new_v4().simple()),
        )
        .await;
        let second_repo_id = create_repo_in_org(
            &state,
            org_id,
            &format!("admission-{}", Uuid::new_v4().simple()),
        )
        .await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "admission-provider",
            &serde_json::json!({
                "display_name":"Admission test", "kind":"openai-compatible", "base_url":"http://model.test/v1",
                "secret_ref":{"store":"kubernetes", "name":"admission-key"}, "external":false, "enabled":true
            }),
            "test-admin",
        ).await?;
        let image = seed_image(&state.model_catalog, org_id.as_uuid()).await;
        let profile_slug = "admission-managed-profile";
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Profile, profile_slug,
            &serde_json::json!({
                "display_name":"Admission worker", "purpose":"quota admission test", "ready":true,
                "allowed_tools":[], "capabilities":["coding"], "isolation":"standard",
                "image": image, "service_account":"managed-agent-worker",
                "cpu_limit":"1", "memory_limit":"1Gi", "deadline_seconds":60
            }),
            "test-admin",
        ).await?;
        let deployment = state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Deployment, "admission-model",
            &serde_json::json!({
                "provider":"admission-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1",
                "capabilities":[], "max_concurrency":1, "enabled":true,
                "token_limit":140, "token_window_seconds":3600, "max_output_tokens":60
            }),
            "test-admin",
        ).await?;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Runtime, "admission-runtime",
            &serde_json::json!({
                "profile_id":profile_slug, "profile_version":1, "role":"coding",
                "deployment":"admission-model", "priority":1, "max_concurrency":1, "enabled":true
            }),
            "test-admin",
        ).await?;
        let make_run = |id, repo_id, subject: &str| metadata::NewAgentRun {
            id,
            repo_id,
            system_id: None,
            spec_change_id: None,
            agent_task_id: None,
            repository_change_id: None,
            parent_run_id: None,
            subject: subject.into(),
            token_kind: "agent".into(),
            harness: "test".into(),
            provider: Some("admission-provider".into()),
            model_id: Some("test-model".into()),
            profile_id: None,
            profile_version: None,
            deployment_id: Some("admission-model".into()),
            deployment_catalog_entity_id: Some(deployment.id),
            deployment_version: Some(1),
            model_secret_store: Some("platform".into()),
            model_secret_name: Some("admission-key".into()),
            model_secret_version: Some(1),
        };
        let run_id = Uuid::new_v4();
        let second_run_id = Uuid::new_v4();
        state
            .agent_runs
            .create(make_run(run_id, repo_id, "admission-agent"))
            .await?;
        state
            .agent_runs
            .create(make_run(
                second_run_id,
                second_repo_id,
                "admission-agent-two",
            ))
            .await?;
        let app = build_app(state);
        let owner = run_grant_as(&pool, "admission-agent", run_id).await;
        let second_owner = run_grant_as(&pool, "admission-agent-two", second_run_id).await;
        let path = format!(
            "/repos/{}/agent-runs/{run_id}/model-requests/admit",
            repo_id.as_uuid()
        );
        let second_path = format!(
            "/repos/{}/agent-runs/{second_run_id}/model-requests/admit",
            second_repo_id.as_uuid()
        );
        let request = serde_json::json!({"request_key":"explore:turn-1", "origin":"explore", "estimated_input_tokens":20});
        let second_request = serde_json::json!({"request_key":"explore:turn-2", "origin":"explore", "estimated_input_tokens":20});
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let first_barrier = barrier.clone();
        let first_app = app.clone();
        let first_path = path.clone();
        let first_owner = owner.clone();
        let first_call = tokio::spawn(async move {
            first_barrier.wait().await;
            post_json_as(&first_app, Some(&first_owner), &first_path, request).await
        });
        let second_barrier = barrier.clone();
        let second_app = app.clone();
        let second_owner_for_call = second_owner.clone();
        let second_path_for_call = second_path.clone();
        let second_call = tokio::spawn(async move {
            second_barrier.wait().await;
            post_json_as(
                &second_app,
                Some(&second_owner_for_call),
                &second_path_for_call,
                second_request,
            )
            .await
        });
        let (first_response, second_response) = tokio::join!(first_call, second_call);
        let (first_status, first_body) = first_response?;
        let (second_status, second_body) = second_response?;
        let created = [first_status, second_status]
            .iter()
            .filter(|status| **status == StatusCode::CREATED)
            .count();
        let denied = [first_status, second_status]
            .iter()
            .filter(|status| **status == StatusCode::TOO_MANY_REQUESTS)
            .count();
        assert_eq!(
            (created, denied),
            (1, 1),
            "independent runs share an atomic reservation: first={first_body}, second={second_body}"
        );
        // The budget is held by a reservation that is not yet reported: it has no expiry in the window, so the
        // refusal gives no retry time (a timestamp is given only when a window expiry frees the budget).
        let refused = if first_status == StatusCode::TOO_MANY_REQUESTS { first_body.clone() } else { second_body.clone() };
        assert_eq!(refused["code"], "token_budget", "{refused}");
        assert!(refused["retry_at"].is_null(), "{refused}");
        let (winner_owner, winner_path, winner_run_id, winner_repo_id, winner_key, admitted) =
            if first_status == StatusCode::CREATED {
                (owner.clone(), path, run_id, repo_id, "explore:turn-1", first_body)
            } else {
                (
                    second_owner.clone(),
                    second_path.clone(),
                    second_run_id,
                    second_repo_id,
                    "explore:turn-2",
                    second_body,
                )
            };
        assert_eq!(admitted.get("send_to_model").and_then(serde_json::Value::as_bool), Some(true));
        assert_eq!(
            admitted.get("reserved_tokens").and_then(serde_json::Value::as_i64), Some(80),
            "server uses the deployment's current output cap"
        );
        let persisted: (String, i64, Option<i64>, bool) = sqlx::query_as(
            "SELECT request_state, reserved_tokens, max_output_tokens, server_recorded_at IS NOT NULL FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2",
        )
        .bind(deployment.id)
        .bind(winner_key)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            persisted,
            ("reserved".into(), 80, Some(60), true),
            "the admission is durable before its caller can continue to outbound HTTP"
        );
        let remaining: i64 = sqlx::query_scalar("SELECT 140::bigint - COALESCE(sum(reserved_tokens), 0)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!(
            remaining, 60,
            "a nonzero remainder can still be too small for the next full reservation"
        );

        let repeated_request = serde_json::json!({"request_key":winner_key, "origin":"explore", "estimated_input_tokens":20});
        let (status, repeated) =
            post_json_as(&app, Some(&winner_owner), &winner_path, repeated_request).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "same durable identity is a read of the existing admission: {repeated}"
        );
        assert_eq!(
            repeated.get("send_to_model").and_then(serde_json::Value::as_bool), Some(false),
            "an ambiguous admission retry must never authorize a second paid call"
        );
        assert_eq!(repeated.get("request_id"), admitted.get("request_id"));

        let (status, conflict) = post_json_as(
            &app,
            Some(&winner_owner),
            &winner_path,
            serde_json::json!({
                "request_key":winner_key, "origin":"explore", "estimated_input_tokens":21
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "a stable key cannot be reused for a different request: {conflict}"
        );
        let usage_path = format!(
            "/repos/{}/agent-runs/{winner_run_id}/usage",
            winner_repo_id.as_uuid()
        );
        let (status, known) = post_json_as(
            &app,
            Some(&winner_owner),
            &usage_path,
            serde_json::json!({
                "request_key":winner_key, "origin":"explore", "input_tokens":5, "output_tokens":10, "request_outcome":"success"
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "complete usage finalizes the existing reservation: {known}"
        );
        assert_eq!(known.get("is_unknown").and_then(serde_json::Value::as_bool), Some(false));
        let (status, budget) = get_json_as(
            &app,
            Some(&winner_owner),
            &format!("/model-catalog/{}/budget", deployment.id),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "budget remains visible after reservation finalization: {budget}"
        );
        assert_eq!(
            budget.get("used_tokens").and_then(serde_json::Value::as_i64), Some(15),
            "actual usage replaces the reservation instead of being added to it"
        );
        assert_eq!(budget.get("reserved_tokens").and_then(serde_json::Value::as_i64), Some(0));

        let unknown_key = "explore:unknown";
        let (status, second_admission) = post_json_as(
            &app,
            Some(&winner_owner),
            &winner_path,
            serde_json::json!({"request_key":unknown_key,"origin":"explore","estimated_input_tokens":20}),
        ).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "actual usage frees capacity for another reservation: {second_admission}"
        );
        assert_eq!(second_admission.get("reserved_tokens").and_then(serde_json::Value::as_i64), Some(80));
        let (status, unknown) = post_json_as(
            &app,
            Some(&winner_owner),
            &usage_path,
            serde_json::json!({"request_key":unknown_key,"origin":"explore","input_tokens":20,"request_outcome":"transient_failure"}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "partial usage finalizes the existing reservation as unknown: {unknown}"
        );
        assert_eq!(unknown.get("is_unknown").and_then(serde_json::Value::as_bool), Some(true));
        let (status, denied_for_unknown) = post_json_as(
            &app,
            Some(&second_owner),
            &second_path,
            serde_json::json!({
                "request_key":"explore:turn-3", "origin":"explore", "estimated_input_tokens":1
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "unknown usage blocks subsequent admission: {denied_for_unknown}"
        );
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!(
            rows, 2,
            "duplicate admission, budget denial and conflicting payload do not create extra ledger rows"
        );

        // A managed run is admitted against the same deployment before either
        // controller can claim its task or create a Job. The depleted UUID is
        // shared across both repositories.
        let create_run = |authorization: String, repository: RepoId| {
            let app = app.clone();
            async move {
                post_json_as(
                    &app,
                    Some(&authorization),
                    &format!("/repos/{}/agent-runs", repository.as_uuid()),
                    serde_json::json!({
                        "harness":"managed", "provider":"openai-compatible", "model_id":"test-model",
                        "profile_id":profile_slug, "profile_version":1,
                        "deployment_id":deployment.id, "deployment_version":1,
                        "model_secret_store":"kubernetes", "model_secret_name":"admission-key"
                    }),
                ).await
            }
        };
        let ((first_status, first_body), (second_status, second_body)) = tokio::join!(
            create_run(owner.clone(), repo_id),
            create_run(second_owner.clone(), second_repo_id),
        );
        assert_eq!(first_status, StatusCode::TOO_MANY_REQUESTS, "first controller cannot create a run without budget: {first_body}");
        assert_eq!(first_body.get("code").and_then(serde_json::Value::as_str), Some("token_budget"));
        assert_eq!(second_status, StatusCode::TOO_MANY_REQUESTS, "another repository cannot bypass the shared budget: {second_body}");
        assert_eq!(second_body.get("code").and_then(serde_json::Value::as_str), Some("token_budget"));
        let runs_after_denial: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_run WHERE deployment_catalog_entity_id = $1",
        )
        .bind(deployment.id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(runs_after_denial, 2, "denied dispatches persist neither a run nor a child grant");

        // plw 4.51 (REQ-PLW-020): a stored configuration whose response is larger than the whole limit is not dispatched and is
        // not made to wait for a window: its own refusal names both numbers, and no run is made.
        sqlx::query("UPDATE catalog_entity_version SET body = body || '{\"max_output_tokens\": 400}'::jsonb WHERE entity_id = $1 AND version = 1").bind(deployment.id).execute(&pool).await?;
        let (status, incompatible) = create_run(owner.clone(), repo_id).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{incompatible}");
        assert_eq!(incompatible.get("code").and_then(serde_json::Value::as_str), Some("token_budget_incompatible"), "{incompatible}");
        assert!(incompatible["retry_at"].is_null(), "no promise to wait: {incompatible}");
        let message = incompatible["message"].as_str().unwrap_or_default();
        assert!(message.contains("400") && message.contains("140"), "both numbers are named: {message}");
        let runs_after_incompatible: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE deployment_catalog_entity_id = $1").bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!(runs_after_incompatible, 2, "an incompatible configuration creates no run");
        Ok(())
    }

    /// model-deployment-token-budget task 6.1: a refused admission is re-estimated against its own
    /// reservation (estimated input plus output cap) on the real ledger, and a reservation larger than the
    /// whole limit never gets a retry time.
    #[tokio::test]
    async fn a_refused_reservation_retries_when_it_fits_and_an_oversized_one_never_does() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let org = common::OrgId::generate();
        state.organizations.create_organization(
            org, None, "Retry Org",
            common::OrgSlug::new(format!("retry_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        let subject = "retry-agent";
        bind_and_invalidate(&state, org, subject, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo = create_repo_in_org(&state, org, &format!("retry-{}", Uuid::new_v4().simple())).await;
        state.model_catalog.create(
            org.as_uuid(), metadata::CatalogKind::Provider, "retry-provider",
            &serde_json::json!({"display_name":"Retry test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"platform", "name":"retry-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await.unwrap();
        let deployment = state.model_catalog.create(
            org.as_uuid(), metadata::CatalogKind::Deployment, "retry-model",
            &serde_json::json!({
                "provider":"retry-provider", "model_id":"test-model",
                "compatibility_profile":"openai-chat-completions-v1", "capabilities":[],
                "max_concurrency":1, "enabled":true,
                "token_limit":1000, "token_window_seconds":3600, "max_output_tokens":500
            }),
            "test-admin",
        ).await.unwrap();
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id: repo, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: subject.into(),
            token_kind: "agent".into(), harness: "test".into(), provider: Some("openai-compatible".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None,
            deployment_id: Some("retry-model".into()), deployment_catalog_entity_id: Some(deployment.id),
            deployment_version: Some(1), model_secret_store: Some("platform".into()),
            model_secret_name: Some("retry-key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        // One known response of 500 tokens is recorded now, so it leaves the window one hour from now.
        state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment.id, repo_id: repo, agent_run_id: run_id, subject: subject.into(),
            request_key: "retry-known".into(), origin: "propose".into(), estimated_input_tokens: 300, max_output_tokens: Some(500),
        }, Some(1000), Some(3600)).await.unwrap().expect("known request was admitted");
        state.model_ledger.record_deployment_usage(model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment.id, repo_id: repo, agent_run_id: run_id, subject: subject.into(),
            request_key: "retry-known".into(), origin: "propose".into(), input_tokens: Some(300), output_tokens: Some(200),
            request_outcome: "success".into(),
        }).await.unwrap();
        let window = state.model_ledger.deployment_usage_window(deployment.id, 3600).await.unwrap();
        let recorded_at = window.events[0].server_recorded_at;

        // Refused: 300 input + 500 output cap = 800 does not fit into the 500 that remain.
        let refused = state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment.id, repo_id: repo, agent_run_id: run_id, subject: subject.into(),
            request_key: "retry-refused".into(), origin: "propose".into(), estimated_input_tokens: 300, max_output_tokens: Some(500),
        }, Some(1000), Some(3600)).await.unwrap();
        assert!(refused.is_none(), "the 800-token reservation must be refused while 500 is used");
        let retry_at = model_core::admission_retry_at(state.model_ledger.as_ref(), deployment.id, 1000, 3600, 500, 800).await.unwrap();
        assert_eq!(
            retry_at,
            Some(recorded_at + chrono::Duration::seconds(3600)),
            "retry only when the refused 800-token reservation fits, i.e. when the known response leaves the window"
        );

        // Oversized: 600 input + 500 output cap = 1100 is larger than the whole limit of 1000.
        let oversized = model_core::admission_retry_at(state.model_ledger.as_ref(), deployment.id, 1000, 3600, 500, 1100).await.unwrap();
        assert_eq!(oversized, None, "a reservation larger than the whole limit never waits for a window expiry");
    }

 

    /// agent-runtime-images REQ-ARI-008 (registry-pull-secret 1.1): the controller is given the credentials of the registry of THE RUN'S image,
    /// for a live run, and nothing else. Against a real `distribution` that asks for a password: the credentials that are issued are the ones
    /// that registry accepts (a password with a colon in it comes whole), a registry without credentials gives 204, and the route refuses an
    /// ended run, a run of another repository, a profile with no image, a caller who does not administer the organization, and a secret that
    /// is not `user:password`. The issue is audited with the run and without the value, and the answer is not cached.
    #[tokio::test]
    async fn the_controller_is_given_the_credentials_of_the_registry_of_the_runs_own_image_and_only_for_a_live_run() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let controller = authenticated_as(&pool, "pull-admin").await;
        let outsider = authenticated_as(&pool, "pull-outsider").await;
        let (org, other_org) = (common::OrgId::generate(), common::OrgId::generate());
        for (id, name) in [(org, "Pull Org"), (other_org, "Other Pull Org")] {
            state.organizations.create_organization(id, None, name, common::OrgSlug::new(format!("pull_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org, "pull-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, other_org, "pull-outsider", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "pull-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org, &format!("pull-{}", Uuid::new_v4().simple())).await;
        let other_repo = create_repo_in_org(&state, org, &format!("pull-other-{}", Uuid::new_v4().simple())).await;
        let app = build_app(state.clone());
        let s = Uuid::new_v4().simple().to_string();
        let catalog = format!("/orgs/{}/model-catalog", org.as_uuid());
        let secrets = |name: &str| format!("/orgs/{}/model-catalog-secrets/{name}", org.as_uuid());

        let open = crate::oci_registry::test_registry::TestRegistry::start(false).await;
        let locked = crate::oci_registry::test_registry::TestRegistry::start(true).await;
        let open_digest = open.push_image("agents/rust", None, "pull-open", false).await;
        let locked_digest = locked.push_image("agents/node", None, "pull-locked", true).await;
        let user = crate::oci_registry::test_registry::USER;
        let password = crate::oci_registry::test_registry::PASSWORD;
        // The password the registry accepts, and a secret that is not user:password.
        for (name, value) in [(format!("pull-{s}"), format!("{user}:{password}")), (format!("nocolon-{s}"), "justapassword".to_owned())] {
            assert_eq!(put_json_as(&app, Some(&controller), &secrets(&name), serde_json::json!({"value": value})).await.0, StatusCode::OK);
        }
        let make = |kind: &str, slug: String, body: serde_json::Value| {
            let (app, controller, catalog) = (app.clone(), controller.clone(), catalog.clone());
            let kind = kind.to_owned();
            async move {
                let (status, made) = post_json_as(&app, Some(&controller), &catalog, serde_json::json!({"kind": kind, "slug": slug, "body": body})).await;
                assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {made}");
            }
        };
        let secret_ref = |name: String| serde_json::json!({"store": "platform", "name": name, "version": 1});
        make("registry", format!("open-{s}"), serde_json::json!({"display_name": "open", "url": open.url(), "enabled": true})).await;
        make("registry", format!("locked-{s}"), serde_json::json!({"display_name": "locked", "url": locked.url(), "secret_ref": secret_ref(format!("pull-{s}")), "enabled": true})).await;
        make("registry", format!("broken-{s}"), serde_json::json!({"display_name": "broken", "url": open.url(), "secret_ref": secret_ref(format!("nocolon-{s}")), "enabled": true})).await;
        make("image", format!("open-img-{s}"), serde_json::json!({"display_name": "o", "registry": format!("open-{s}"), "reference": format!("{}/agents/rust@{open_digest}", open.host()), "stack_tags": ["rust"], "roles": ["coding"]})).await;
        make("image", format!("locked-img-{s}"), serde_json::json!({"display_name": "l", "registry": format!("locked-{s}"), "reference": format!("{}/agents/node@{locked_digest}", locked.host()), "stack_tags": ["node"], "roles": ["coding"]})).await;
        // The image of the registry with the broken secret is written straight to the repository: the route that verifies it would refuse the secret too.
        state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Image, &format!("broken-img-{s}"), &serde_json::json!({"display_name": "b", "registry": format!("broken-{s}"), "reference": format!("{}/agents/rust@{open_digest}", open.host()), "roles": ["coding"], "stack_tags": [], "tags": []}), "test").await.unwrap();
        let profile = |image: Option<String>| {
            let mut body = serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "allowed_tools": ["get_working_agreement"], "capabilities": ["coding"], "isolation": "standard", "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60});
            if let Some(image) = image { body["image"] = serde_json::json!(image); }
            body
        };
        for (name, image) in [("locked-prof", Some(format!("locked-img-{s}"))), ("open-prof", Some(format!("open-img-{s}"))), ("broken-prof", Some(format!("broken-img-{s}")))] {
            make("profile", format!("{name}-{s}"), profile(image)).await;
        }
        // A profile that lost its image (written before images existed) cannot be created now; make one and strip it as the old platform wrote it.
        let bare = state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, &format!("bare-prof-{s}"), &profile(Some(format!("open-img-{s}"))), "test").await.unwrap();
        let mut legacy = profile(None);
        legacy["image_digest"] = serde_json::json!("old/worker@sha256:abc");
        sqlx::query("UPDATE catalog_entity_version SET body = $2 WHERE entity_id = $1 AND version = 1").bind(bare.id).bind(&legacy).execute(&pool).await.unwrap();

        let agent_scope = auth::pat::AgentScope { repo_ids: Some(vec![repo_id, other_repo]), path_globs: None, tool_allowlist: Some(vec!["get_working_agreement".to_owned()]), agent_run_id: None };
        let agent_token = auth::pat::create_agent_scoped(&pool, "pull-agent", "pull test agent", None, agent_scope).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let run_of = |repo: RepoId, profile: String| {
            let (app, agent) = (app.clone(), agent.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repo.as_uuid()), serde_json::json!({"harness": "managed", "model_id": "m", "profile_id": profile, "profile_version": 1})).await;
                assert_eq!(status, StatusCode::CREATED, "{created}");
                created["id"].as_str().unwrap().to_owned()
            }
        };
        let issue = |auth: Option<String>, repo: RepoId, run: String| {
            let app = app.clone();
            async move {
                let mut request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/registry-pull-credential", repo.as_uuid())).header("content-type", "application/json");
                if let Some(auth) = auth { request = request.header("authorization", auth); }
                let response = app.oneshot(request.body(Body::from("{}")).unwrap()).await.unwrap();
                let (status, cache) = (response.status(), response.headers().get("cache-control").and_then(|v| v.to_str().ok()).map(str::to_owned));
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, cache, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };

        // The registry with a password: what is issued is what that registry accepts, and the host is the image's.
        let locked_run = run_of(repo_id, format!("locked-prof-{s}")).await;
        let (status, cache, issued) = issue(Some(controller.clone()), repo_id, locked_run.clone()).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!((issued["registry_host"].clone(), issued["username"].clone(), issued["password"].clone()), (serde_json::json!(locked.host()), serde_json::json!(user), serde_json::json!(password)));
        let credentials = crate::oci_registry::Credentials { username: issued["username"].as_str().unwrap().to_owned(), password: issued["password"].as_str().unwrap().to_owned() };
        crate::oci_registry::head_manifest(&crate::oci_registry::client(), &locked.url(), "agents/node", &locked_digest, crate::oci_registry::Access { credentials: Some(&credentials), login: None }).await.expect("the issued credentials are the registry's");
        // A password with a colon in it comes whole: the secret is split at the first colon only.
        assert_eq!(put_json_as(&app, Some(&controller), &secrets(&format!("pull-{s}")), serde_json::json!({"value": format!("{user}:{password}:with:colons")})).await.0, StatusCode::OK);
        let (_, _, colons) = issue(Some(controller.clone()), repo_id, locked_run.clone()).await;
        assert_eq!(colons["password"], format!("{password}:with:colons"));
        assert_eq!(put_json_as(&app, Some(&controller), &secrets(&format!("pull-{s}")), serde_json::json!({"value": format!("{user}:{password}")})).await.0, StatusCode::OK);

        // A registry without credentials: nothing to issue.
        let open_run = run_of(repo_id, format!("open-prof-{s}")).await;
        let (status, _, body) = issue(Some(controller.clone()), repo_id, open_run.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        // The refusals. The run is the key: a run of the other repository, a caller outside the organization, nobody.
        let (status, _, _) = issue(Some(controller.clone()), other_repo, locked_run.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a run is asked for under its own repository only");
        let (status, _, body) = issue(Some(outsider.clone()), repo_id, locked_run.clone()).await;
        assert!(status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED, "{status}: {body}");
        assert!(!body.to_string().contains(password));
        let (status, _, _) = issue(None, repo_id, locked_run.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // The agent that owns the run is not the controller: it does not administer the organization.
        let (status, _, body) = issue(Some(agent.clone()), repo_id, locked_run.clone()).await;
        assert!(status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED, "{status}: {body}");
        assert!(!body.to_string().contains(password));
        // A profile with no image, and a registry whose secret is not user:password.
        let bare_run = run_of(repo_id, format!("bare-prof-{s}")).await;
        let (status, _, body) = issue(Some(controller.clone()), repo_id, bare_run).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.to_string().contains("names no image"), "a profile with no image says so, it is not 'the image is gone': {body}");
        let broken_run = run_of(repo_id, format!("broken-prof-{s}")).await;
        let (status, _, body) = issue(Some(controller.clone()), repo_id, broken_run).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.to_string().contains("user") && body.to_string().contains("password"), "the reason says what the secret must hold: {body}");
        // An ended run is given nothing.
        sqlx::query("UPDATE agent_run SET status = 'completed', finished_at = now() WHERE id = $1").bind(Uuid::parse_str(&locked_run).unwrap()).execute(&pool).await.unwrap();
        let (status, _, body) = issue(Some(controller.clone()), repo_id, locked_run.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(!body.to_string().contains(password));

        // Every issue is audited with the run, and the audit holds no value.
        let audited: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND payload->>'action' = 'registry_secret_resolved' AND payload->>'run_id' = $2")
            .bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(&locked_run).fetch_all(&pool).await.unwrap();
        assert_eq!(audited.len(), 2, "one record per issue (the two before the run ended): {audited:?}");
        assert!(!serde_json::to_string(&audited).unwrap().contains(password), "the audit trail must not hold a password");
    }

    /// model-deployment-token-budget task 2.4, decision 1: while a deployment's quota is on, the model
    /// key goes only to a run that holds a live admitted reservation on it -- a worker built before
    /// admission never calls the admit route, so it never has one, and this is what stops it calling
    /// the provider. A deployment with no quota configured is unaffected (back-compat).
    #[tokio::test]
    async fn a_model_key_is_issued_only_to_a_run_with_a_live_admitted_reservation() {
        let repo_root = tempfile::tempdir().unwrap();
        let mut state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let blob_root = tempfile::tempdir().unwrap();
        state.blob_store = Arc::new(storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::Fs { root: blob_root.path().to_string_lossy().to_string() }).unwrap());
        let controller = authenticated_as(&pool, "admission-key-admin").await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(
            org_id, None, "Admission Key Org",
            common::OrgSlug::new(format!("admission_key_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        bind_and_invalidate(&state, org_id, "admission-key-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("admission-key-{}", Uuid::new_v4().simple())).await;
        let image = seed_image(&state.model_catalog, org_id.as_uuid()).await;
        let app = build_app(state.clone());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let key = "sk-admission-bound-secret-7788";
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/key-{s}", org_id.as_uuid()), serde_json::json!({"value": key})).await;
        assert_eq!(status, StatusCode::OK);
        // Created directly on the catalog repository, like the retry_at test above: the REST route's own
        // risk-acceptance gate refuses a quota on a deployment model verification has not confirmed, which
        // this test has no reason to drive through. 2.4's admission-bound key check runs regardless of how
        // the deployment got its quota.
        let profile = format!("admission-key-profile-{s}");
        let runtime = format!("admission-key-runtime-{s}");
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Profile, &profile,
            &serde_json::json!({"display_name": "Admission key test", "purpose": "test admission-bound key issuance", "ready": true, "allowed_tools": ["get_working_agreement"], "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60}),
            "test-admin",
        ).await.unwrap();
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, &format!("provider-{s}"),
            &serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "platform", "name": format!("key-{s}"), "version": 1}, "external": false, "enabled": true}),
            "test-admin",
        ).await.unwrap();
        let deployment = state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Deployment, &format!("dep-{s}"),
            &serde_json::json!({
                "provider": format!("provider-{s}"), "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [],
                "max_concurrency": 1, "enabled": true,
                "token_limit": 1000, "token_window_seconds": 3600, "max_output_tokens": 500
            }),
            "test-admin",
        ).await.unwrap();
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Runtime, &runtime,
            &serde_json::json!({"profile_id": profile, "profile_version": 1, "role": "coding", "deployment": format!("dep-{s}"), "priority": 1, "max_concurrency": 1, "enabled": true}),
            "test-admin",
        ).await.unwrap();
        let deployment_entity = deployment.id.to_string();
        bind_and_invalidate(&state, org_id, "admission-key-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let agent_scope = auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: Some(vec!["get_working_agreement".to_owned()]), agent_run_id: None };
        let agent_token = auth::pat::create_agent_scoped(&pool, "admission-key-agent", "admission key test agent", None, agent_scope).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let (status, created) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repo_id.as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": profile, "profile_version": 1,
            "deployment_id": deployment_entity, "deployment_version": 1,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let run_id = created["id"].as_str().expect("created Agent Run response has its id").to_owned();
        let run_agent = run_grant_as(&pool, "admission-key-agent", Uuid::parse_str(&run_id).unwrap()).await;

        let issue = |auth: String, repo: RepoId, run: String, dep: String| {
            let app = app.clone();
            async move {
                let request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/model-credential", repo.as_uuid())).header("authorization", auth).header("content-type", "application/json").body(Body::from(serde_json::json!({"deployment_id": dep, "deployment_version": 1}).to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };

        // Before 2.4's check ever reserves anything for this run, the key must not be issued.
        let (status, refused) = issue(controller.clone(), repo_id, run_id.clone(), deployment_entity.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no key before the run has a live admitted reservation: {refused}");
        assert!(!refused.to_string().contains(key));

        // The real admission route -- the same one 2.1/2.2 put in front of every managed model call.
        let (status, admitted) = post_json_as(&app, Some(&run_agent), &format!("/repos/{}/agent-runs/{run_id}/model-requests/admit", repo_id.as_uuid()), serde_json::json!({
            "deployment_catalog_entity_id": deployment_entity, "request_key": "admission-key-request-1", "origin": "coding-edit", "estimated_input_tokens": 100,
        })).await;
        assert_eq!(status, StatusCode::CREATED, "{admitted}");
        assert_eq!(admitted["send_to_model"], true);

        // Now the run holds a live reservation on this deployment: the key is issued.
        let (status, issued) = issue(controller.clone(), repo_id, run_id.clone(), deployment_entity.clone()).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["value"], key);
    }

    /// model-deployment-token-budget task 1.4 (REQ-AOBS-004): the live
    /// deployment budget is organization-readable, combines repositories,
    /// and never presents an unknown report as free capacity.
    #[tokio::test]
    async fn deployment_budget_read_uses_the_shared_window_and_org_read_gate() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let (org, other_org) = (common::OrgId::generate(), common::OrgId::generate());
        for (id, label) in [(org, "Budget Org"), (other_org, "Other Budget Org")] {
            state.organizations.create_organization(
                id,
                None,
                label,
                common::OrgSlug::new(format!("budget_{}", Uuid::new_v4().simple())).unwrap(),
            ).await.unwrap();
        }
        for (id, subject, role) in [
            (org, "budget-agent-one", metadata::Role::Developer),
            (org, "budget-agent-two", metadata::Role::Developer),
            (org, "budget-reader", metadata::Role::Reader),
            (other_org, "foreign-budget-reader", metadata::Role::Reader),
        ] {
            bind_and_invalidate(&state, id, subject, role, metadata::Effect::Allow).await;
        }
        let repo_one = create_repo_in_org(&state, org, &format!("budget-one-{}", Uuid::new_v4().simple())).await;
        let repo_two = create_repo_in_org(&state, org, &format!("budget-two-{}", Uuid::new_v4().simple())).await;
        let provider = state.model_catalog.create(
            org.as_uuid(), metadata::CatalogKind::Provider, "budget-provider",
            &serde_json::json!({"display_name":"Budget test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"platform", "name":"budget-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await.unwrap();
        let configured_body = serde_json::json!({
            "provider":"budget-provider", "model_id":"test-model",
            "compatibility_profile":"openai-chat-completions-v1", "capabilities":[],
            "max_concurrency":1, "enabled":true,
            "token_limit":100, "token_window_seconds":3600, "max_output_tokens":20
        });
        let deployment = state.model_catalog.create(
            org.as_uuid(), metadata::CatalogKind::Deployment, "budget-model", &configured_body, "test-admin",
        ).await.unwrap();
        let make_run = |id, repo_id, subject: &str| metadata::NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: subject.into(),
            token_kind: "agent".into(), harness: "test".into(), provider: Some("openai-compatible".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None,
            deployment_id: Some("budget-model".into()), deployment_catalog_entity_id: Some(deployment.id),
            deployment_version: Some(1), model_secret_store: Some("platform".into()),
            model_secret_name: Some("budget-key".into()), model_secret_version: Some(1),
        };
        let run_one = Uuid::new_v4();
        let run_two = Uuid::new_v4();
        state.agent_runs.create(make_run(run_one, repo_one, "budget-agent-one")).await.unwrap();
        state.agent_runs.create(make_run(run_two, repo_two, "budget-agent-two")).await.unwrap();
        let report = |run_id, repo_id, key: &str, subject: &str, input_tokens, output_tokens| model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment.id, repo_id, agent_run_id: run_id, subject: subject.into(),
            request_key: key.into(), origin: "propose".into(), input_tokens, output_tokens,
            request_outcome: if output_tokens.is_some() { "success" } else { "unknown" }.into(),
        };
        for (run_id, repo_id, key, subject, estimate) in [
            (run_one, repo_one, "budget-1", "budget-agent-one", 12),
            (run_two, repo_two, "budget-2", "budget-agent-two", 20),
        ] {
            state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: deployment.id, repo_id, agent_run_id: run_id, subject: subject.into(),
                request_key: key.into(), origin: "propose".into(), estimated_input_tokens: estimate, max_output_tokens: Some(20),
            }, Some(100), Some(3600)).await.unwrap().expect("budget request was admitted");
        }
        state.model_ledger.record_deployment_usage(report(run_one, repo_one, "budget-1", "budget-agent-one", Some(12), Some(18))).await.unwrap();
        state.model_ledger.record_deployment_usage(report(run_two, repo_two, "budget-2", "budget-agent-two", Some(20), Some(10))).await.unwrap();
        let diagnostic_key = "verify-budget-event";
        assert!(state.model_ledger.admit_diagnostic_usage_request(model_core::NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment.id, operation_id: Uuid::new_v4(), request_key: diagnostic_key.into(),
            origin: "model_verification".into(), reserved_tokens: 20,
        }, Some(100), Some(3600)).await.unwrap());
        state.model_ledger.record_diagnostic_usage(deployment.id, diagnostic_key, Some(3), Some(2)).await.unwrap();

        let app = build_app(state.clone());
        let reader = authenticated_as(&pool, "budget-reader").await;
        let foreign_reader = authenticated_as(&pool, "foreign-budget-reader").await;
        let uri = format!("/model-catalog/{}/budget", deployment.id);
        let (status, budget) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK, "an organization Reader can see budget status: {budget}");
        assert_eq!(budget["status"], "available");
        assert_eq!(budget["used_tokens"], 65, "managed requests and diagnostics share one deployment counter");
        assert_eq!(budget["remaining_tokens"], 35);
        assert_eq!(budget["reserved_tokens"], 0, "the final diagnostic usage replaces its reservation");
        assert_eq!(budget["token_limit"], 100);
        assert!(budget["next_expiry_at"].is_string());
        assert!(budget["retry_at"].is_string());
        assert!(budget["history_started_at"].is_string());
        assert_eq!(budget["history_complete"], false, "the ledger does not claim to reconstruct pre-ledger totals");

        state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment.id, repo_id: repo_one, agent_run_id: run_one, subject: "budget-agent-one".into(),
            request_key: "budget-unknown".into(), origin: "propose".into(), estimated_input_tokens: 1, max_output_tokens: Some(20),
        }, Some(100), Some(3600)).await.unwrap().expect("unknown-usage request was admitted");
        state.model_ledger.record_deployment_usage(report(run_one, repo_one, "budget-unknown", "budget-agent-one", Some(1), None)).await.unwrap();
        let (status, blocked) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK, "unknown usage is a visible budget state: {blocked}");
        assert_eq!(blocked["status"], "unknown");
        assert_eq!(blocked["unknown_events"], 1);
        assert_eq!(blocked["remaining_tokens"], 0, "unknown usage must not appear as free budget");
        assert!(blocked["retry_at"].is_string(), "unknown usage leaves a visible re-evaluation time");
        assert!(blocked["next_expiry_at"].is_string());
        assert!(blocked["retry_at"].as_str().unwrap() >= blocked["next_expiry_at"].as_str().unwrap(), "the earliest event expiry is not a retry promise while a later unknown event remains");

        assert_eq!(get_json_as(&app, None, &uri).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(get_json_as(&app, Some(&foreign_reader), &uri).await.0, StatusCode::FORBIDDEN);
        let _ = provider;
    }

    #[tokio::test]
    async fn a_deployments_key_is_issued_only_to_a_live_run_in_its_organization_and_every_issue_is_audited() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org, other) = (common::OrgId::generate(), common::OrgId::generate());
        for (o, name) in [(org, "Cred Org"), (other, "Cred Other")] {
            state.organizations.create_organization(o, None, name, common::OrgSlug::new(format!("cred_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org, "ctl", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-c", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "run-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let controller = authenticated_as(&pool, "ctl").await;
        let developer = authenticated_as(&pool, "dev-c").await;
        let mut repos = Vec::new();
        for (owner, label) in [(org, "one"), (org, "two"), (other, "foreign")] {
            let repo = RepoId::generate();
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(format!("cred-{label}-{}", Uuid::new_v4().simple())).unwrap(), Some(owner.as_uuid()), "/tmp/unused").await.unwrap();
            repos.push(repo);
        }
        let agent_scope = auth::pat::AgentScope { repo_ids: Some(vec![repos[0]]), path_globs: None, tool_allowlist: Some(vec!["get_working_agreement".to_owned()]), agent_run_id: None };
        let agent_token = auth::pat::create_agent_scoped(&pool, "run-agent", "credential test agent", None, agent_scope).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let app = build_app(state);
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let key = "sk-run-scoped-secret-value-7788";
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/key-{s}", org.as_uuid()), serde_json::json!({"value": key})).await;
        assert_eq!(status, StatusCode::OK);
        let provider = |store: &str, name: String| serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": store, "name": name, "version": 1}, "external": false, "enabled": true});
        let deployment = |provider: &str| serde_json::json!({"provider": provider, "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": true});
        let profile = format!("credential-profile-{s}");
        let runtime = format!("credential-runtime-{s}");
        let mut profile_entity: Option<String> = None;
        let mut deployment_entity: Option<String> = None;
        for (kind, slug, body) in [
            ("profile", profile.clone(), serde_json::json!({"display_name": "Credential test", "purpose": "test scoped model credential issuance", "ready": true, "allowed_tools": ["get_working_agreement"], "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})),
            ("provider", format!("held-{s}"), provider("platform", format!("key-{s}"))),
            ("provider", format!("outside-{s}"), provider("kubernetes", "elsewhere".into())),
            ("deployment", format!("dep-held-{s}"), deployment(&format!("held-{s}"))),
            ("deployment", format!("dep-outside-{s}"), deployment(&format!("outside-{s}"))),
            ("runtime", runtime.clone(), serde_json::json!({"profile_id": profile, "profile_version": 1, "role": "coding", "deployment": format!("dep-held-{s}"), "priority": 1, "max_concurrency": 1, "enabled": true})),
        ] {
            let (status, created) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
            assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            if kind == "profile" {
                profile_entity = created["id"].as_str().map(str::to_owned);
            }
            if kind == "deployment" && slug == format!("dep-held-{s}") {
                deployment_entity = created["id"].as_str().map(str::to_owned);
            }
        }
        let deployment_entity = deployment_entity.expect("created deployment has a catalog UUID");

        // Create a real managed run through the REST contract. Its persisted
        // deployment and SecretStore version are what the issue endpoint trusts.
        let (status, created) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repos[0].as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": profile, "profile_version": 1,
            "deployment_id": deployment_entity, "deployment_version": 1,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "managed run creation accepts the canonical catalog UUID: {created}");
        assert_eq!(created["deployment_catalog_entity_id"], deployment_entity);
        let run_id = created["id"].as_str().expect("created Agent Run response has its id").to_owned();
        let (status, legacy_run) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repos[0].as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": profile, "profile_version": 1,
            "deployment_id": format!("dep-held-{s}"), "deployment_version": 1,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "legacy deployment slug remains accepted: {legacy_run}");
        assert_eq!(legacy_run["deployment_catalog_entity_id"], deployment_entity);
        // A deployment edit advances its version without changing identity. The
        // earlier run remains bound to version 1 and can still get that version's key.
        let (_, deployment_before_edit) = get_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_entity}")).await;
        let mut edited_deployment = deployment_before_edit["body"].clone();
        edited_deployment["model_id"] = serde_json::json!("m-v2");
        let (status, edited_deployment) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_entity}"), serde_json::json!({"expected_version": 1, "body": edited_deployment, "accept_unverified": true})).await;
        assert_eq!((status, edited_deployment["id"].as_str(), edited_deployment["version"].as_i64()), (StatusCode::OK, Some(deployment_entity.as_str()), Some(2)), "deployment versions retain their catalog identity");

        let issue = |auth: String, repo: RepoId, run: String, dep: String| {
            let (app, pool) = (app.clone(), pool.clone());
            async move {
                // the key is asked for the version the run is bound to (a run made after a deployment edit holds 2)
                let (version,): (i32,) = sqlx::query_as("SELECT deployment_version FROM agent_run WHERE id = $1").bind(Uuid::parse_str(&run).unwrap()).fetch_one(&pool).await.unwrap();
                let request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/model-credential", repo.as_uuid())).header("authorization", auth).header("content-type", "application/json").body(Body::from(serde_json::json!({"deployment_id": dep, "deployment_version": version}).to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let cache = response.headers().get("cache-control").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, cache, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };

        // The controller (an administrator) gets it for the live run; not cacheable.
        let (status, cache, issued) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["value"], key);
        assert_eq!(cache.as_deref(), Some("no-store"));
        let (status, _, issued_again) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::OK, "a repeated run-bound issue is allowed while the run and binding remain live: {issued_again}");
        assert_eq!(issued_again["value"], key);

        // Everyone and everything else is refused, and no plaintext is in the refusal.
        let refusals = [
            ("a developer", issue(developer.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await, StatusCode::FORBIDDEN),
            ("a repository of another organization", issue(controller.clone(), repos[2], run_id.clone(), format!("dep-held-{s}")).await, StatusCode::NOT_FOUND),
            ("a run of a different repository", issue(controller.clone(), repos[1], run_id.clone(), format!("dep-held-{s}")).await, StatusCode::NOT_FOUND),
            ("a different deployment not bound to this run", issue(controller.clone(), repos[0], run_id.clone(), format!("dep-outside-{s}")).await, StatusCode::FORBIDDEN),
            ("an unknown deployment", issue(controller.clone(), repos[0], run_id.clone(), "no-such".into()).await, StatusCode::FORBIDDEN),
        ];
        for (label, (status, _, body), want) in &refusals {
            assert_eq!(status, want, "{label}: {body}");
            assert!(!body.to_string().contains(key), "{label}: a refusal must not carry the key");
        }

        // Live stand 2026-09-25: a profile edited after its runtime was written (a new image, more memory)
        // is still that runtime's profile. The runtime names the profile by slug; the version it was written
        // with must not make every later run "not an enabled runtime of this profile" (403). A second profile
        // and runtime keep this apart from what the rest of the test does to the first.
        let (_, first) = get_json_as(&app, Some(&controller), &format!("/model-catalog/{}", profile_entity.clone().expect("the profile was created"))).await;
        let second_profile = format!("edited-profile-{s}");
        let (status, second) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": "profile", "slug": second_profile, "body": first["body"], "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::CREATED, "{second}");
        let (status, made) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": "runtime", "slug": format!("edited-runtime-{s}"), "body": {"profile_id": second_profile, "profile_version": 1, "role": "coding", "deployment": format!("dep-held-{s}"), "priority": 1, "max_concurrency": 1, "enabled": true}, "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let mut edited_body = first["body"].clone();
        edited_body["memory_limit"] = serde_json::json!("2Gi");
        let (status, edited) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{}", second["id"].as_str().unwrap()), serde_json::json!({"expected_version": 1, "body": edited_body})).await;
        assert_eq!((status, edited["version"].as_i64()), (StatusCode::OK, Some(2)), "{edited}");
        let (status, after_edit) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repos[0].as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": second_profile, "profile_version": 2,
            "deployment_id": format!("dep-held-{s}"), "deployment_version": 2,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "a run of the edited profile version must be created: {after_edit}");
        // Live stand 2026-09-30: and it must get its key. The runtime still names profile version 1;
        // the feed already follows the profile by slug, the key issue must not refuse the same run
        // as "the run's profile/deployment runtime was revoked" (409).
        let edited_run = after_edit["id"].as_str().expect("the run of the edited profile has its id").to_owned();
        let (status, _, issued) = issue(controller.clone(), repos[0], edited_run, format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::OK, "a run of the edited profile version must get its key: {issued}");
        assert_eq!(issued["value"], key);

        // Rotating the SecretStore name removes its previous version. A live
        // run stays pinned to v1 and must not silently receive the new value.
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/key-{s}", org.as_uuid()), serde_json::json!({"value": "sk-rotated-secret-value"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "a run pinned to the removed v1 must not be rebound to v2: {body}");
        assert!(!body.to_string().contains("sk-rotated-secret-value"));

        // A run that has ended gets nothing.
        sqlx::query("UPDATE agent_run SET status = 'completed' WHERE id = $1").bind(Uuid::parse_str(&run_id).unwrap()).execute(&pool).await.unwrap();
        let (status, _, body) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");

        // Every resolution is audited, with the run and actor and never the value.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let resolved: Vec<&serde_json::Value> = rows.iter().map(|(p,)| p).filter(|p| p["action"] == "secret_resolved").collect();
        assert_eq!(resolved.len(), 3, "every successful resolution has its own audit record: {rows:?}");
        assert_eq!((resolved[0]["run_id"].as_str(), resolved[0]["actor"].as_str()), (Some(run_id.as_str()), Some("ctl")));
        assert!(!serde_json::to_string(&rows).unwrap().contains(key));
    }

    /// agent-coding-iteration REQ-ACI-016: the advisor's consultations are counted in the database against
    /// the limit of the run's profile, and its key is issued only for the deployment that profile names.
    /// A profile with no advisor allows no consultation however high its number; concurrent takes of the
    /// last consultation grant exactly one; a key for any other deployment, or to anyone but an
    /// administrator, or for an ended run, is refused.
    #[tokio::test]
    async fn an_advisor_consultation_is_counted_in_the_database_and_its_key_is_the_profiles_advisors_only() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Advisor Org", common::OrgSlug::new(format!("adv_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "adv-ctl", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "adv-dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "adv-run-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let controller = authenticated_as(&pool, "adv-ctl").await;
        let developer = authenticated_as(&pool, "adv-dev").await;
        let repo = RepoId::generate();
        state.git_backend.create_repo(repo).await.unwrap();
        state.metadata.create_repository(repo, common::RepoPath::new(format!("adv-{}", Uuid::new_v4().simple())).unwrap(), Some(org.as_uuid()), "/tmp/unused").await.unwrap();
        let agent_scope = auth::pat::AgentScope { repo_ids: Some(vec![repo]), path_globs: None, tool_allowlist: Some(vec!["get_working_agreement".to_owned()]), agent_run_id: None };
        let agent_token = auth::pat::create_agent_scoped(&pool, "adv-run-agent", "advisor test agent", None, agent_scope).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let app = build_app(state.clone());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let (own_key, advisor_key) = ("sk-executor-own-key-1111", "sk-advisor-own-key-2222");
        for (name, value) in [(format!("own-{s}"), own_key), (format!("adv-{s}"), advisor_key)] {
            let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/{name}", org.as_uuid()), serde_json::json!({"value": value})).await;
            assert_eq!(status, StatusCode::OK);
        }
        let provider = |name: String| serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "platform", "name": name, "version": 1}, "external": false, "enabled": true});
        let deployment = |provider: &str| serde_json::json!({"provider": provider, "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": true});
        let profile_body = |advisor: Option<String>, consultations: u32| {
            let mut body = serde_json::json!({"display_name": "Advisor test", "purpose": "advisor", "ready": true, "allowed_tools": ["get_working_agreement"], "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "advisor_consultations_per_attempt": consultations});
            if let Some(advisor) = advisor { body["advisor_deployment"] = serde_json::json!(advisor); }
            body
        };
        let (with_advisor, without_advisor) = (format!("with-advisor-{s}"), format!("without-advisor-{s}"));
        let (executor_dep, advisor_dep, other_dep) = (format!("dep-exec-{s}"), format!("dep-adv-{s}"), format!("dep-other-{s}"));
        let mut advisor_entity = String::new();
        for (kind, slug, body) in [
            ("provider", format!("own-{s}"), provider(format!("own-{s}"))),
            ("provider", format!("adv-{s}"), provider(format!("adv-{s}"))),
            ("deployment", executor_dep.clone(), deployment(&format!("own-{s}"))),
            ("deployment", advisor_dep.clone(), deployment(&format!("adv-{s}"))),
            ("deployment", other_dep.clone(), deployment(&format!("adv-{s}"))),
            ("profile", with_advisor.clone(), profile_body(Some(advisor_dep.clone()), 2)),
            ("profile", without_advisor.clone(), profile_body(None, 5)),
            ("runtime", format!("rt-with-{s}"), serde_json::json!({"profile_id": with_advisor, "profile_version": 1, "role": "coding", "deployment": executor_dep, "priority": 1, "max_concurrency": 1, "enabled": true})),
            ("runtime", format!("rt-without-{s}"), serde_json::json!({"profile_id": without_advisor, "profile_version": 1, "role": "coding", "deployment": executor_dep, "priority": 1, "max_concurrency": 1, "enabled": true})),
        ] {
            let (status, created) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
            assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            if slug == advisor_dep { advisor_entity = created["id"].as_str().unwrap().to_owned(); }
        }
        // A profile cannot name an advisor deployment the catalog does not hold.
        let (status, refused) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": "profile", "slug": format!("dangling-{s}"), "body": profile_body(Some("no-such-deployment".into()), 1), "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a dangling advisor_deployment is refused: {refused}");

        let make_run = |profile: String| {
            let (app, agent) = (app.clone(), agent.clone());
            let (executor_dep, s) = (executor_dep.clone(), s.clone());
            async move {
                let (status, run) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repo.as_uuid()), serde_json::json!({
                    "harness": "managed", "provider": "openai-compatible", "model_id": "m", "profile_id": profile, "profile_version": 1,
                    "deployment_id": executor_dep, "deployment_version": 1,
                    "model_secret_store": "platform", "model_secret_name": format!("own-{s}"), "model_secret_version": 1
                })).await;
                assert_eq!(status, StatusCode::CREATED, "{run}");
                run["id"].as_str().unwrap().to_owned()
            }
        };
        let take = |run: String, purpose: &'static str| {
            let (app, agent) = (app.clone(), agent.clone());
            async move { post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs/{run}/advisor-consultations", repo.as_uuid()), serde_json::json!({"purpose": purpose})).await }
        };
        let rows = |run: String| {
            let pool = pool.clone();
            async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_run_advisor_consultation WHERE run_id = $1").bind(Uuid::parse_str(&run).unwrap()).fetch_one(&pool).await.unwrap() }
        };

        // The profile's limit (2) is the count: two granted, then refused, and the refusal is an answer.
        let run = make_run(with_advisor.clone()).await;
        let run_uuid = Uuid::parse_str(&run).unwrap();
        let advisor_uuid = Uuid::parse_str(&advisor_entity).unwrap();
        let advisor_pin: (Option<Uuid>, Option<i32>) = sqlx::query_as(
            "SELECT advisor_deployment_catalog_entity_id, advisor_deployment_version FROM agent_run WHERE id = $1",
        ).bind(run_uuid).fetch_one(&pool).await.unwrap();
        assert_eq!(advisor_pin, (Some(advisor_uuid), Some(1)), "the run pins the advisor entity and version selected by its profile version");
        let latest_advisor = state.model_catalog.new_version(advisor_uuid, 1, &deployment(&format!("own-{s}")), "adv-ctl").await.unwrap();
        assert_eq!(latest_advisor.version, 2);
        assert_eq!(latest_advisor.body["provider"], format!("own-{s}"));
        let pinned_advisor = state.model_catalog.get_version(advisor_uuid, 1).await.unwrap();
        assert_eq!(pinned_advisor.body["provider"], format!("adv-{s}"));

        let request_key = format!("advisor-receipt-{s}");
        state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: advisor_uuid, repo_id: repo, agent_run_id: run_uuid, subject: "adv-run-agent".into(),
            request_key: request_key.clone(), origin: "advisor-plan".into(), estimated_input_tokens: 8, max_output_tokens: None,
        }, None, None).await.unwrap().expect("the pinned advisor request is admitted");
        let (advisor_receipt, created) = state.model_ledger.record_deployment_usage(model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: advisor_uuid, repo_id: repo, agent_run_id: run_uuid, subject: "adv-run-agent".into(),
            request_key, origin: "advisor-plan".into(), input_tokens: None, output_tokens: None,
            request_outcome: "transient_failure".into(),
        }).await.unwrap();
        assert!(!created, "the receipt finalizes the reservation admitted above, it does not add a row");
        assert_eq!(advisor_receipt.request_outcome, "transient_failure");

        let (status, first) = take(run.clone(), "plan").await;
        assert_eq!((status, &first["granted"], &first["used"], &first["limit"]), (StatusCode::OK, &serde_json::json!(true), &serde_json::json!(1), &serde_json::json!(2)), "{first}");
        let (_, second) = take(run.clone(), "failure").await;
        assert_eq!((&second["granted"], &second["used"]), (&serde_json::json!(true), &serde_json::json!(2)), "{second}");
        let (status, third) = take(run.clone(), "plan").await;
        assert_eq!((status, &third["granted"], &third["used"]), (StatusCode::OK, &serde_json::json!(false), &serde_json::json!(2)), "{third}");
        assert_eq!(rows(run.clone()).await, 2, "a refused take leaves no row: the count survives any restart of the Pod");
        let (status, _) = take(run.clone(), "anything-else").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Concurrent takes of a fresh allowance of 2: exactly two are granted and none fails.
        let racing = make_run(with_advisor.clone()).await;
        let answers = futures::future::join_all((0..6).map(|_| take(racing.clone(), "plan"))).await;
        assert!(answers.iter().all(|(status, _)| *status == StatusCode::OK), "{answers:?}");
        assert_eq!(answers.iter().filter(|(_, body)| body["granted"] == true).count(), 2, "{answers:?}");
        assert_eq!(rows(racing).await, 2);

        // A profile naming no advisor allows none, whatever number it carries (5 here).
        let plain = make_run(without_advisor.clone()).await;
        let (_, none) = take(plain.clone(), "plan").await;
        assert_eq!((&none["granted"], &none["limit"]), (&serde_json::json!(false), &serde_json::json!(0)), "{none}");
        assert_eq!(rows(plain).await, 0);

        // The advisor's key: the controller gets the advisor's own, for the deployment the profile names.
        let issue = |auth: String, run: String, dep: String, role: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut body = serde_json::json!({"deployment_id": dep, "deployment_version": 1});
                if let Some(role) = role { body["role"] = serde_json::json!(role); }
                let request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/model-credential", repo.as_uuid())).header("authorization", auth).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };
        let (status, issued) = issue(controller.clone(), run.clone(), advisor_dep.clone(), Some("advisor")).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["value"], advisor_key, "the advisor's own key, not the executor's");
        let (status, issued_by_id) = issue(controller.clone(), run.clone(), advisor_entity.clone(), Some("advisor")).await;
        assert_eq!((status, &issued_by_id["value"]), (StatusCode::OK, &serde_json::json!(advisor_key)), "the canonical catalog id names it too");
        let (status, own) = issue(controller.clone(), run.clone(), executor_dep.clone(), None).await;
        assert_eq!((status, &own["value"]), (StatusCode::OK, &serde_json::json!(own_key)), "the run's own key stays as it was");
        let refusals = [
            ("the executor's deployment asked for as the advisor", issue(controller.clone(), run.clone(), executor_dep.clone(), Some("advisor")).await, StatusCode::FORBIDDEN),
            ("a deployment the profile does not name", issue(controller.clone(), run.clone(), other_dep.clone(), Some("advisor")).await, StatusCode::FORBIDDEN),
            ("a developer", issue(developer.clone(), run.clone(), advisor_dep.clone(), Some("advisor")).await, StatusCode::FORBIDDEN),
            ("an unknown role", issue(controller.clone(), run.clone(), advisor_dep.clone(), Some("root")).await, StatusCode::BAD_REQUEST),
        ];
        let plain_run = make_run(without_advisor.clone()).await;
        let no_advisor = issue(controller.clone(), plain_run, advisor_dep.clone(), Some("advisor")).await;
        for (label, (status, body), want) in refusals.iter().chain([&("a profile with no advisor", no_advisor, StatusCode::FORBIDDEN)]) {
            assert_eq!(status, want, "{label}: {body}");
            assert!(!body.to_string().contains(advisor_key) && !body.to_string().contains(own_key), "{label}: a refusal must not carry a key");
        }
        sqlx::query("UPDATE agent_run SET status = 'completed' WHERE id = $1").bind(Uuid::parse_str(&run).unwrap()).execute(&pool).await.unwrap();
        let (status, body) = issue(controller.clone(), run.clone(), advisor_dep.clone(), Some("advisor")).await;
        assert_eq!(status, StatusCode::CONFLICT, "an ended run gets no advisor key: {body}");
        let (status, _) = take(run.clone(), "plan").await;
        assert_eq!(status, StatusCode::CONFLICT, "an ended run consults no advisor");

        // Each issue is on record as the advisor's, with the run and never the value.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let advisor_issues = rows.iter().filter(|(p,)| p["action"] == "advisor_secret_resolved").count();
        assert_eq!(advisor_issues, 2, "{rows:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains(advisor_key));
    }

    /// Not a test: serves a real server (ephemeral database, no Kafka) with one
    /// organization, an administrator and a worker profile, for looking at the
    /// models page in a browser. `cargo test -p server -- --ignored serve_model_catalog_for_ui --nocapture`
    #[tokio::test]
    #[ignore = "keeps a server alive for a browser; prints MODELS_UI_READY"]
    async fn serve_model_catalog_for_ui() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{port}")).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Acme", common::OrgSlug::new(format!("acme_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "bob", metadata::Role::Developer, metadata::Effect::Allow).await;
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, "explore-worker", &serde_json::json!({"ready": true, "capabilities": ["explore", "read-only"], "isolation": "standard", "image": image, "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "4Gi", "deadline_seconds": 900}), "alice").await.unwrap();
        for path in ["acme-web", "acme-api"] {
            let repo = RepoId::generate();
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(path.to_owned()).unwrap(), Some(org.as_uuid()), "/tmp/unused").await.unwrap();
        }
        let admin = auth::pat::create(&pool, "alice", "models ui admin", None).await.unwrap().token;
        let developer = auth::pat::create(&pool, "bob", "models ui developer", None).await.unwrap().token;
        let app = build_app(state);
        let serving = app.clone();
        tokio::spawn(async move { axum::serve(listener, serving).await.unwrap() });
        eprintln!("MODELS_UI_READY port={port} org={} admin={admin} developer={developer}", org.as_uuid());
        tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
    }

    /// plw 4.50 (REQ-PLW-019): the response limit is the deployment's own setting, independent of the budget. A deployment with
    /// no limit and no budget is admitted with no limit; one with a limit and no budget is admitted with exactly that limit
    /// and reserves nothing against a quota it does not have.
    #[tokio::test]
    async fn a_response_limit_is_admitted_without_a_budget_and_no_limit_is_admitted_as_none() -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Limit Admission Org", common::OrgSlug::new(format!("limadm_{}", Uuid::new_v4().simple()))?).await?;
        bind_and_invalidate(&state, org_id, "limit-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("limit-admission-{}", Uuid::new_v4().simple())).await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "limit-provider",
            &serde_json::json!({"display_name":"Limit test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"kubernetes", "name":"limit-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await?;
        let app = build_app(state.clone());
        for (slug, limit) in [("limit-none", None), ("limit-explicit", Some(77_i64))] {
            let mut body = serde_json::json!({"provider":"limit-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1", "capabilities":[], "max_concurrency":1, "enabled":true});
            if let Some(limit) = limit { body["max_output_tokens"] = serde_json::json!(limit); }
            let deployment = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Deployment, slug, &body, "test-admin").await?;
            let run_id = Uuid::new_v4();
            state.agent_runs.create(metadata::NewAgentRun {
                id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
                subject: "limit-agent".into(), token_kind: "agent".into(), harness: "test".into(), provider: Some("limit-provider".into()),
                model_id: Some("test-model".into()), profile_id: None, profile_version: None, deployment_id: Some(slug.into()),
                deployment_catalog_entity_id: Some(deployment.id), deployment_version: Some(1),
                model_secret_store: Some("platform".into()), model_secret_name: Some("limit-key".into()), model_secret_version: Some(1),
            }).await?;
            let owner = run_grant_as(&pool, "limit-agent", run_id).await;
            let (status, admitted) = post_json_as(&app, Some(&owner), &format!("/repos/{}/agent-runs/{run_id}/model-requests/admit", repo_id.as_uuid()),
                serde_json::json!({"request_key":"turn-1", "origin":"coding", "estimated_input_tokens":20})).await;
            assert_eq!(status, StatusCode::CREATED, "{slug}: {admitted}");
            assert_eq!(admitted["send_to_model"], true, "{slug}: {admitted}");
            match limit {
                None => assert!(admitted["max_output_tokens"].is_null(), "{slug}: the platform named a response limit of its own: {admitted}"),
                Some(limit) => assert_eq!(admitted["max_output_tokens"], limit, "{slug}: {admitted}"),
            }
            assert_eq!(admitted["reserved_tokens"], 0, "{slug}: a deployment without a budget reserves nothing: {admitted}");
        }
        Ok(())
    }

    /// plw 4.48 (REQ-PLW-017): admission of a deployment whose breaker is open is refused with its own code and the end of the
    /// cooldown, before anything is reserved; it is admitted again when the cooldown ends or the setting is removed.
    #[tokio::test]
    async fn admission_refuses_with_its_own_code_while_the_breaker_of_the_deployment_is_open() -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Breaker Org", common::OrgSlug::new(format!("brk_{}", Uuid::new_v4().simple()))?).await?;
        bind_and_invalidate(&state, org_id, "brk-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("brk-admission-{}", Uuid::new_v4().simple())).await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "brk-provider",
            &serde_json::json!({"display_name":"Breaker test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"kubernetes", "name":"brk-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await?;
        let body = |breaker: bool| {
            let mut body = serde_json::json!({"provider":"brk-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1", "capabilities":[], "max_concurrency":1, "enabled":true});
            if breaker { body["provider_circuit_breaker"] = serde_json::json!({"failure_threshold": 2, "cooldown_seconds": 300}); }
            body
        };
        let deployment = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Deployment, "brk-model", &body(true), "test-admin").await?;
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "brk-agent".into(), token_kind: "agent".into(), harness: "test".into(), provider: Some("brk-provider".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None, deployment_id: Some("brk-model".into()),
            deployment_catalog_entity_id: Some(deployment.id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("brk-key".into()), model_secret_version: Some(1),
        }).await?;
        let app = build_app(state.clone());
        let grant = run_grant_as(&pool, "brk-agent", run_id).await;
        let admit = |key: &'static str| {
            let (app, grant, path) = (app.clone(), grant.clone(), format!("/repos/{}/agent-runs/{run_id}/model-requests/admit", repo_id.as_uuid()));
            async move { post_json_as(&app, Some(&grant), &path, serde_json::json!({"request_key": key, "origin":"coding", "estimated_input_tokens":10})).await }
        };
        let ledger = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1").bind(deployment.id).fetch_one(&pool).await.unwrap() };

        let (status, admitted) = admit("closed-1").await;
        assert_eq!(status, StatusCode::CREATED, "a deployment with a closed breaker is admitted: {admitted}");

        sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id, state, generation, opened_at, cooldown_until) VALUES ($1, 'open', 1, now(), now() + interval '300 seconds')")
            .bind(deployment.id).execute(&pool).await?;
        let (status, refused) = admit("open-1").await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
        assert_eq!(refused["code"], "deployment_circuit_open", "{refused}");
        let retry_at = chrono::DateTime::parse_from_rfc3339(refused["retry_at"].as_str().expect("the refusal names the end of the cooldown"))?;
        assert!((290..=300).contains(&(retry_at.timestamp() - chrono::Utc::now().timestamp())), "{refused}");
        assert_eq!(ledger().await, 1, "a refused request reserves nothing: only the request admitted before is on the ledger");

        // The cooldown ends: the first request is the probe and the worker is told how long it may run; a second one is refused.
        sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(deployment.id).execute(&pool).await?;
        let (status, probe) = admit("after-cooldown").await;
        assert_eq!((status, probe["probe_deadline_seconds"].as_u64()), (StatusCode::CREATED, Some(300)), "the first request after the cooldown is the probe: {probe}");
        let (status, refused) = admit("while-probing").await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("deployment_circuit_open")), "{refused}");
        let (state_after, holder): (String, Option<String>) = sqlx::query_as("SELECT state, probe_request_key FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1").bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!((state_after.as_str(), holder.as_deref()), ("half_open", Some("after-cooldown")));
        let (status, ordinary) = admit("after-cooldown").await;
        assert_eq!(status, StatusCode::OK, "asking again with the same key is the same admission, not a second one: {ordinary}");
        assert!(ordinary["probe_deadline_seconds"].is_u64() && ordinary["send_to_model"] == false, "{ordinary}");

        // The probe answers: the breaker is closed and everybody is admitted again, without a deadline.
        let (status, receipt) = post_json_as(&app, Some(&grant), &format!("/repos/{}/agent-runs/{run_id}/usage", repo_id.as_uuid()),
            serde_json::json!({"request_key":"after-cooldown", "origin":"coding", "input_tokens":1, "output_tokens":1, "request_outcome":"success"})).await;
        assert_eq!(status, StatusCode::OK, "{receipt}");
        let (status, normal) = admit("after-close").await;
        assert_eq!((status, normal["probe_deadline_seconds"].is_null()), (StatusCode::CREATED, true), "{normal}");

        // The breaker opens once more; a version of the deployment without the setting has no breaker, whatever the state says.
        sqlx::query("UPDATE model_deployment_breaker SET state = 'open', generation = generation + 1, cooldown_until = now() + interval '300 seconds', probe_request_key = NULL, probe_expires_at = NULL WHERE deployment_catalog_entity_id = $1").bind(deployment.id).execute(&pool).await?;
        state.model_catalog.new_version(deployment.id, 1, &body(false), "test-admin").await?;
        let (status, admitted) = admit("setting-removed").await;
        assert_eq!(status, StatusCode::CREATED, "a version without the setting has no breaker: {admitted}");
        Ok(())
    }

    /// plw 4.48: the request that holds the probe permit and is then refused by the token budget never reached the model; the permit
    /// goes back, so the breaker is not held shut for the length of a permit by a request that sent nothing.
    #[tokio::test]
    async fn a_probe_the_budget_refuses_gives_its_permit_back() -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Probe Budget Org", common::OrgSlug::new(format!("prb_{}", Uuid::new_v4().simple()))?).await?;
        bind_and_invalidate(&state, org_id, "prb-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("prb-admission-{}", Uuid::new_v4().simple())).await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "prb-provider",
            &serde_json::json!({"display_name":"Probe budget test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"kubernetes", "name":"prb-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await?;
        let deployment = state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Deployment, "prb-model",
            &serde_json::json!({"provider":"prb-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1", "capabilities":[], "max_concurrency":1, "enabled":true,
                "token_limit":1000, "token_window_seconds":3600, "max_output_tokens":500, "provider_circuit_breaker":{"failure_threshold":2, "cooldown_seconds":300}}),
            "test-admin",
        ).await?;
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "prb-agent".into(), token_kind: "agent".into(), harness: "test".into(), provider: Some("prb-provider".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None, deployment_id: Some("prb-model".into()),
            deployment_catalog_entity_id: Some(deployment.id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("prb-key".into()), model_secret_version: Some(1),
        }).await?;
        let app = build_app(state.clone());
        let grant = run_grant_as(&pool, "prb-agent", run_id).await;
        let admit = |key: &'static str| {
            let (app, grant, path) = (app.clone(), grant.clone(), format!("/repos/{}/agent-runs/{run_id}/model-requests/admit", repo_id.as_uuid()));
            async move { post_json_as(&app, Some(&grant), &path, serde_json::json!({"request_key": key, "origin":"coding", "estimated_input_tokens":300})).await }
        };
        // 300 + 500 = 800 of the 1000 are reserved by the first request: a second one cannot fit.
        let (status, filled) = admit("fills-the-window").await;
        assert_eq!(status, StatusCode::CREATED, "{filled}");
        sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id, state, generation, opened_at, cooldown_until) VALUES ($1, 'open', 1, now(), now() - interval '1 second')")
            .bind(deployment.id).execute(&pool).await?;

        let (status, refused) = admit("probe-without-room").await;
        assert_eq!((status, refused["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("token_budget")), "{refused}");
        let (state_now, holder): (String, Option<String>) = sqlx::query_as("SELECT state, probe_request_key FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1").bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!((state_now.as_str(), holder), ("half_open", None), "the budget refused the probe and the permit is free again");
        Ok(())
    }

    /// plw 4.47 (REQ-PLW-017): admit and the receipt name a deployment from the request body, but only the deployment
    /// pinned on the Run is accepted; another deployment of the same organization gets nothing recorded.
    #[tokio::test]
    async fn admit_and_receipt_refuse_a_deployment_the_run_is_not_pinned_to() -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Pin Org", common::OrgSlug::new(format!("pin_{}", Uuid::new_v4().simple()))?).await?;
        bind_and_invalidate(&state, org_id, "pin-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("pin-admission-{}", Uuid::new_v4().simple())).await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "pin-provider",
            &serde_json::json!({"display_name":"Pin test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"kubernetes", "name":"pin-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await?;
        let mut deployments = Vec::new();
        for slug in ["pinned-model", "other-model"] {
            deployments.push(state.model_catalog.create(
                org_id.as_uuid(), metadata::CatalogKind::Deployment, slug,
                &serde_json::json!({"provider":"pin-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1", "capabilities":[], "max_concurrency":1, "enabled":true}),
                "test-admin",
            ).await?);
        }
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "pin-agent".into(), token_kind: "agent".into(), harness: "test".into(), provider: Some("pin-provider".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None, deployment_id: Some("pinned-model".into()),
            deployment_catalog_entity_id: Some(deployments[0].id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("pin-key".into()), model_secret_version: Some(1),
        }).await?;
        let app = build_app(state.clone());
        let grant = run_grant_as(&pool, "pin-agent", run_id).await;
        let base = format!("/repos/{}/agent-runs/{run_id}", repo_id.as_uuid());
        let rows = |deployment: Uuid| {
            let pool = pool.clone();
            async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1").bind(deployment).fetch_one(&pool).await.unwrap() }
        };

        let (status, refused) = post_json_as(&app, Some(&grant), &format!("{base}/model-requests/admit"),
            serde_json::json!({"deployment_catalog_entity_id": deployments[1].id, "request_key":"foreign-1", "origin":"coding", "estimated_input_tokens":10})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "admit for a deployment that is not the Run's: {refused}");
        assert_eq!(rows(deployments[1].id).await, 0, "a refused admit leaves nothing behind");

        let (status, receipt) = post_json_as(&app, Some(&grant), &format!("{base}/usage"),
            serde_json::json!({"deployment_catalog_entity_id": deployments[1].id, "request_key":"foreign-1", "origin":"coding", "input_tokens":1, "output_tokens":1, "request_outcome":"success"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a receipt for a deployment that is not the Run's: {receipt}");
        assert_eq!(rows(deployments[1].id).await, 0, "a refused receipt records nothing");

        let (status, admitted) = post_json_as(&app, Some(&grant), &format!("{base}/model-requests/admit"),
            serde_json::json!({"deployment_catalog_entity_id": deployments[0].id, "request_key":"own-1", "origin":"coding", "estimated_input_tokens":10})).await;
        assert_eq!(status, StatusCode::CREATED, "the pinned deployment is admitted: {admitted}");
        assert_eq!(rows(deployments[0].id).await, 1);
        Ok(())
    }

    /// plw 4.51 (REQ-PLW-020): a request whose own reservation is larger than the whole limit is refused with its size and
    /// the limit, no retry time and no ledger row; one that only finds the window busy keeps the retry time. A stored
    /// configuration with a response larger than the limit is not available to dispatch and says why.
    #[tokio::test]
    async fn an_impossible_request_is_refused_with_its_size_and_a_busy_window_keeps_its_retry_time() -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Fit Admission Org", common::OrgSlug::new(format!("fitadm_{}", Uuid::new_v4().simple()))?).await?;
        bind_and_invalidate(&state, org_id, "fit-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("fit-admission-{}", Uuid::new_v4().simple())).await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "fit-provider",
            &serde_json::json!({"display_name":"Fit test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"kubernetes", "name":"fit-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await?;
        let deployment = state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Deployment, "fit-model",
            &serde_json::json!({"provider":"fit-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1", "capabilities":[], "max_concurrency":1, "enabled":true, "token_limit":1000, "token_window_seconds":3600, "max_output_tokens":500}),
            "test-admin",
        ).await?;
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "fit-agent".into(), token_kind: "agent".into(), harness: "test".into(), provider: Some("fit-provider".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None, deployment_id: Some("fit-model".into()),
            deployment_catalog_entity_id: Some(deployment.id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("fit-key".into()), model_secret_version: Some(1),
        }).await?;
        let app = build_app(state.clone());
        let owner = run_grant_as(&pool, "fit-agent", run_id).await;
        let admit = format!("/repos/{}/agent-runs/{run_id}/model-requests/admit", repo_id.as_uuid());
        let ledger = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1").bind(deployment.id).fetch_one(&pool).await.unwrap() };

        // 600 input + 500 response = 1100 > 1000: a different refusal, with both numbers, no retry time, nothing recorded.
        let (status, refused) = post_json_as(&app, Some(&owner), &admit, serde_json::json!({"request_key":"too-big", "origin":"coding", "estimated_input_tokens":600})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "token_request_exceeds_budget", "{refused}");
        assert!(refused["retry_at"].is_null(), "{refused}");
        assert_eq!((refused["needed_tokens"].as_i64(), refused["token_limit"].as_i64()), (Some(1100), Some(1000)), "{refused}");
        let message = refused["message"].as_str().unwrap();
        assert!(message.contains("1100") && message.contains("1000"), "the refusal shows the reservation against the limit: {message}");
        assert_eq!(ledger().await, 0, "an impossible request leaves no reservation behind");

        // The window is busy: 700 used. 300 + 500 = 800 fits an empty window, not this one: the ordinary budget denial with its time.
        state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment.id, repo_id, agent_run_id: run_id, subject: "fit-agent".into(),
            request_key: "busy".into(), origin: "coding".into(), estimated_input_tokens: 500, max_output_tokens: None,
        }, None, None).await?.expect("the earlier request was admitted");
        state.model_ledger.record_deployment_usage(model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment.id, repo_id, agent_run_id: run_id, subject: "fit-agent".into(),
            request_key: "busy".into(), origin: "coding".into(), input_tokens: Some(500), output_tokens: Some(200), request_outcome: "success".into(),
        }).await?;
        let (status, busy) = post_json_as(&app, Some(&owner), &admit, serde_json::json!({"request_key":"busy-window", "origin":"coding", "estimated_input_tokens":300})).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{busy}");
        assert_eq!(busy["code"], "token_budget", "{busy}");
        assert!(busy["retry_at"].is_string(), "a busy window names when it may fit: {busy}");

        // A stored configuration with a response larger than the whole limit: not available to dispatch, reason named, nothing reset.
        let used_before = state.model_ledger.deployment_usage_window(deployment.id, 3600).await?.events.len();
        sqlx::query("UPDATE catalog_entity_version SET body = body || '{\"max_output_tokens\": 4000}'::jsonb WHERE entity_id = $1 AND version = 1").bind(deployment.id).execute(&pool).await?;
        let budget = crate::model_catalog::managed_deployment_budget_available(&state, deployment.id).await?.expect("the deployment has a budget");
        assert!(!budget.available && budget.incompatible == Some((4000, 1000)), "available={} incompatible={:?}", budget.available, budget.incompatible);
        assert_eq!(state.model_ledger.deployment_usage_window(deployment.id, 3600).await?.events.len(), used_before, "the diagnosis does not clear usage");
        Ok(())
    }
