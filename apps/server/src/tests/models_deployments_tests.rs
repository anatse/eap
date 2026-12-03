use super::*;

    /// `model-provider-admin` (REQ-MPA-001/002): the administrator REST over
    /// the versioned catalog -- role-gated, versioned, and audited, including
    /// the attempts that were refused.
    #[tokio::test]
    async fn model_catalog_rest_is_admin_only_versioned_and_audited() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org_a, org_b) = (common::OrgId::generate(), common::OrgId::generate());
        for (org, name) in [(org_a, "Catalog A"), (org_b, "Catalog B")] {
            state.organizations.create_organization(org, None, name, common::OrgSlug::new(format!("catalog_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org_a, "admin-a", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_a, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_b, "admin-b", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-a").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let other_admin = authenticated_as(&pool, "admin-b").await;
        let app = build_app(state);
        let list_uri = format!("/orgs/{}/model-catalog", org_a.as_uuid());
        let provider = |url: &str| serde_json::json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": url, "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true});

        // A developer cannot create; the refusal is on record, with who asked.
        let (status, _) = post_json_as(&app, Some(&developer), &list_uri, serde_json::json!({"kind": "provider", "slug": "ollama", "body": provider("http://a/v1")})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = get_json_as(&app, Some(&developer), &list_uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "even reading the catalog is an administrator's");

        // An administrator can.
        let (status, created) = post_json_as(&app, Some(&admin), &list_uri, serde_json::json!({"kind": "provider", "slug": "ollama", "body": provider("http://a/v1")})).await;
        assert_eq!(status, StatusCode::CREATED, "got {created}");
        assert_eq!((created["version"].as_i64(), created["created_by"].as_str()), (Some(1), Some("admin-a")));
        let id = created["id"].as_str().unwrap().to_owned();
        let entity_uri = format!("/model-catalog/{id}");

        // An edit is a new version; a stale edit is a conflict, not an overwrite.
        let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": provider("http://b/v1")})).await;
        assert_eq!(status, StatusCode::OK, "got {edited}");
        assert_eq!(edited["version"], 2);
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": provider("http://c/v1")})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (_, history) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/history")).await;
        let history = history.as_array().unwrap();
        assert_eq!(history.iter().map(|v| v["version"].as_i64().unwrap()).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(history[1]["body"]["base_url"], "http://a/v1", "the first version is unchanged");

        // Another organization's administrator, and a developer, cannot reach it by id.
        for who in [&other_admin, &developer] {
            let (status, _) = get_json_as(&app, Some(who), &entity_uri).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let (status, _) = put_json_as(&app, Some(who), &entity_uri, serde_json::json!({"expected_version": 2, "body": provider("http://evil/v1")})).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        assert_eq!(get_json_as(&app, Some(&admin), &entity_uri).await.1["body"]["base_url"], "http://b/v1", "a refused edit changed nothing");

        // A key pasted into the body is refused and never echoed back.
        let secret = "sk-live-do-not-echo-0123456789";
        let (status, refused) = post_json_as(&app, Some(&admin), &list_uri, serde_json::json!({"kind": "provider", "slug": "leaky", "body": {"display_name": "x", "kind": "openai-compatible", "base_url": "http://x", "secret_ref": {"store": "kubernetes", "name": "n"}, "external": true, "enabled": true, "api_key": secret}})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "got {refused}");
        assert!(!refused.to_string().contains(secret), "the response must not echo the value: {refused}");

        // The audit trail: who did what, and the refusals; and no body, so no secret.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id")
            .bind(events::MODEL_CATALOG_CHANGED_TOPIC)
            .bind(org_a.as_uuid())
            .fetch_all(&pool)
            .await
            .unwrap();
        let trail: Vec<(String, String)> = rows.iter().map(|(p,)| (p["action"].as_str().unwrap().to_owned(), p["actor"].as_str().unwrap().to_owned())).collect();
        assert_eq!(trail.first(), Some(&("denied".to_owned(), "dev-a".to_owned())), "{trail:?}");
        assert!(trail.contains(&("created".to_owned(), "admin-a".to_owned())), "{trail:?}");
        assert!(trail.contains(&("versioned".to_owned(), "admin-a".to_owned())), "{trail:?}");
        assert!(trail.iter().filter(|(a, _)| a == "denied").count() >= 4, "every refused attempt is on record: {trail:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains(secret));
        let versioned = rows.iter().map(|(p,)| p).find(|p| p["action"] == "versioned").unwrap();
        assert_eq!((versioned["kind"].as_str(), versioned["slug"].as_str(), versioned["version"].as_i64()), (Some("provider"), Some("ollama"), Some(2)));
    }

    /// `model-provider-admin` (REQ-MPA-004, design.md §5): `GET /agent-catalog`
    /// serves the catalog as the controller's own `DispatchCatalog`. Proven the
    /// only way that matters: the response goes into the real `from_json`, and
    /// the parsed catalog is asked to dispatch a real explore task.
    #[tokio::test]
    async fn agent_catalog_is_a_dispatch_catalog_the_controller_can_parse_and_dispatch_from() {
        use agent_controller_core::{DispatchCatalog, DispatchRequest, IsolationClass, ProfileRole, TaskRequirements};
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org_a, org_b) = (common::OrgId::generate(), common::OrgId::generate());
        for (org, name) in [(org_a, "Catalog Feed A"), (org_b, "Catalog Feed B")] {
            state.organizations.create_organization(org, None, name, common::OrgSlug::new(format!("feed_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org_a, "controller-a", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_a, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_b, "controller-b", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let controller = authenticated_as(&pool, "controller-a").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let controller_b = authenticated_as(&pool, "controller-b").await;
        let image = seed_image(&state.model_catalog, org_a.as_uuid()).await;
        let app = build_app(state);
        let uri_a = format!("/orgs/{}/model-catalog", org_a.as_uuid());
        let uri_b = format!("/orgs/{}/model-catalog", org_b.as_uuid());

        // Slugs are global, and other tests in this binary use similar names.
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (profile_slug, provider_slug, deployment_slug, runtime_slug) = (format!("explore-worker-{s}"), format!("local-ollama-{s}"), format!("qwen-explorer-{s}"), format!("explore-{s}"));
        let make = |kind: &'static str, slug: &str, body: serde_json::Value| (kind, slug.to_owned(), body);
        let entities = [
            make("profile", &profile_slug, serde_json::json!({"display_name": "Explore worker", "purpose": "Answer questions from the repository", "ready": true, "capabilities": ["explore", "read-only", "mvp"], "isolation": "standard", "image": image, "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "4Gi", "deadline_seconds": 900, "max_model_rounds": 32, "max_tool_calls": 256})),
            make("provider", &provider_slug, serde_json::json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": "http://qwen-ollama:11434/v1", "secret_ref": {"store": "kubernetes", "name": "agent-worker-model-credentials", "version": 1}, "external": false, "enabled": true})),
            make("deployment", &deployment_slug, serde_json::json!({"provider": provider_slug, "model_id": "qwen2.5-coder:1.5b-instruct", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "notes": "For requirements use the requirement search."}, "history": {"max_chars": 6000}, "capabilities": ["tool_calling"], "max_concurrency": 1, "enabled": true})),
            make("runtime", &runtime_slug, serde_json::json!({"profile_id": profile_slug, "profile_version": 1, "role": "explore", "deployment": deployment_slug, "priority": 100, "max_concurrency": 1, "allowed_networks": ["platform-api", "model-endpoint"], "enabled": true})),
        ];
        let mut deployment_id = String::new();
        let mut profile_id = String::new();
        for (kind, slug, body) in &entities {
            let (status, created) = post_json_as(&app, Some(&controller), &uri_a, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
            assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            if *kind == "profile" {
                profile_id = created["id"].as_str().unwrap().to_owned();
            }
            if *kind == "deployment" {
                deployment_id = created["id"].as_str().unwrap().to_owned();
            }
        }
        // Organization B publishes something the first controller must never see.
        let (status, _) = post_json_as(&app, Some(&controller_b), &uri_b, serde_json::json!({"kind": "provider", "slug": format!("b-private-{s}"), "body": entities[1].2.clone()})).await;
        assert_eq!(status, StatusCode::CREATED);

        let fetch = |auth: String, etag: Option<String>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder().uri("/agent-catalog").header("authorization", auth);
                if let Some(etag) = etag {
                    request = request.header("if-none-match", etag);
                }
                let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let etag = response.headers().get("etag").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, etag, bytes)
            }
        };

        // 1. The controller's own parser accepts it, and it can dispatch from it.
        let (status, etag, bytes) = fetch(controller.clone(), None).await;
        assert_eq!(status, StatusCode::OK);
        let etag = etag.expect("an ETag");
        let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let keys: Vec<&str> = document.as_object().unwrap().keys().map(String::as_str).collect();
        assert!(keys.iter().all(|k| ["profiles", "deployments", "runtimes", "assignments", "processes", "stack_dictionaries"].contains(k)), "the body must hold nothing DispatchCatalog denies, got {keys:?}");
        let catalog = DispatchCatalog::from_json(&bytes).expect("the controller's own parser must accept the feed");
        // 04b2eb8a5 scoped feed runtimes to their owning organization, so a
        // request without it is rejected as `not_assigned`; the feed belongs
        // to org A's controller, and dispatch must name that organization.
        let request = || DispatchRequest {
            repo_id: "repo".into(),
            organization_id: Some(org_a.as_uuid().to_string()),
            role: ProfileRole::Explore,
            requirements: TaskRequirements { required_capabilities: vec!["explore".into()], optional_capabilities: vec![], minimum_isolation: IsolationClass::Standard },
            in_flight: std::collections::BTreeMap::new(),
        };
        let selection = catalog.dispatch(&request()).expect("an explore task must be dispatchable from the feed");
        assert_eq!(selection.deployment.model_id, "qwen2.5-coder:1.5b-instruct");
        assert_eq!(selection.deployment.base_url, "http://qwen-ollama:11434/v1", "the URL comes from the provider");
        assert_eq!((selection.deployment.credential_ref.store.as_str(), selection.deployment.credential_ref.name.as_str()), ("kubernetes", "agent-worker-model-credentials"));
        assert_eq!(selection.deployment.skills.as_ref().map(|s| s.max_chars), Some(4000), "the skills profile travels with the deployment version");
        assert_eq!(selection.deployment.skills.as_ref().and_then(|s| s.notes.as_deref()), Some("For requirements use the requirement search."), "and so do its notes, through the real REST, the catalog and the feed");
        assert_eq!(selection.deployment.history.as_ref().map(|h| h.max_chars), Some(6000), "the history profile travels with the deployment version too");
        assert_eq!((selection.deployment.version, selection.runtime.deployment_version), (1, 1));
        assert!(catalog.deployments.iter().all(|d| !d.id.starts_with("b-private")) && catalog.deployments.len() == 1, "another organization's entities are not in this feed");

        // 2. Nothing changed: not modified. A caller with another scope has another validator.
        let (status, _, _) = fetch(controller.clone(), Some(etag.clone())).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        let (_, other_etag, _) = fetch(controller_b.clone(), None).await;
        assert_ne!(other_etag, Some(etag.clone()), "a different scope must not share a validator");
        // A write in an organization this caller cannot see does not change its validator.
        let (status, _) = post_json_as(&app, Some(&controller_b), &uri_b, serde_json::json!({"kind": "provider", "slug": format!("b-second-{s}"), "body": entities[1].2.clone()})).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(fetch(controller.clone(), Some(etag.clone())).await.0, StatusCode::NOT_MODIFIED, "an unrelated write must not invalidate this poll");

        // A profile edit follows the current version without rewriting its runtime.
        let mut changed_profile = entities[0].2.clone();
        changed_profile["deadline_seconds"] = serde_json::json!(901);
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{profile_id}"), serde_json::json!({"expected_version": 1, "body": changed_profile})).await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, updated) = fetch(controller.clone(), None).await;
        let updated = DispatchCatalog::from_json(&updated).unwrap();
        let current = updated.for_profile(&profile_slug, None).dispatch(&request()).unwrap();
        assert_eq!((current.profile.version, current.runtime.profile_version), (2, 2));
        assert!(updated.for_profile(&profile_slug, Some(1)).dispatch(&request()).is_err());

        // 3. An edit through the REST is a new version, seen by the next poll.
        let mut edited = entities[2].2.clone();
        edited["model_id"] = serde_json::json!("qwen2.5-coder:7b-instruct");
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_id}"), serde_json::json!({"expected_version": 1, "body": edited, "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, new_etag, bytes) = fetch(controller.clone(), Some(etag.clone())).await;
        assert_eq!(status, StatusCode::OK, "the old validator must no longer match");
        assert_ne!(new_etag, Some(etag));
        let selection = DispatchCatalog::from_json(&bytes).unwrap().dispatch(&request()).unwrap();
        assert_eq!(selection.deployment.model_id, "qwen2.5-coder:7b-instruct");
        assert_eq!((selection.deployment.version, selection.runtime.deployment_version), (2, 2), "new tasks pin the new version");

        // 4. A disabled deployment is not ready, so it is not selected.
        let mut disabled = edited.clone();
        disabled["enabled"] = serde_json::json!(false);
        put_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_id}"), serde_json::json!({"expected_version": 2, "body": disabled})).await;
        let (_, _, bytes) = fetch(controller.clone(), None).await;
        let catalog = DispatchCatalog::from_json(&bytes).unwrap();
        assert!(!catalog.deployments[0].ready);
        assert!(catalog.dispatch(&request()).is_err(), "a disabled deployment must not be dispatched to");
        assert!(catalog.for_profile(&profile_slug, None).dispatch(&request()).is_err());

        // 5. Someone who administers nothing sees an empty catalog, not someone else's.
        let (status, _, bytes) = fetch(developer, None).await;
        assert_eq!(status, StatusCode::OK);
        let catalog = DispatchCatalog::from_json(&bytes).unwrap();
        assert!(catalog.profiles.is_empty() && catalog.deployments.is_empty() && catalog.runtimes.is_empty());
    }

    /// `model-provider-admin` (REQ-MPA-003): a provider key is entered once and
    /// is only ever a name and a version afterwards -- not in any response, not
    /// in the audit trail -- while it really is in the SecretStore, rotates
    /// without leaving the old value behind, and is gone once revoked.
    #[tokio::test]
    async fn a_provider_key_is_entered_once_and_never_read_back() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let store = state.secret_store.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Key Org", common::OrgSlug::new(format!("keys_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-k", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-k", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-k").await;
        let developer = authenticated_as(&pool, "dev-k").await;
        let app = build_app(state);
        let key_uri = format!("/orgs/{}/model-catalog-secrets/openai-key", org.as_uuid());
        let catalog_uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let (first, second) = ("sk-first-secret-value-0001", "sk-second-secret-value-0002");
        let resolve = |secret_id: Uuid| {
            let store = store.clone();
            async move { store.resolve(common::SecretId::new(secret_id)).await.map(|v| String::from_utf8(v.as_bytes().to_vec()).unwrap()) }
        };
        let stored_id = || {
            let pool = pool.clone();
            let org = org.as_uuid();
            async move { sqlx::query_as::<_, (Uuid,)>("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = 'openai-key'").bind(org).fetch_optional(&pool).await.unwrap().map(|r| r.0) }
        };

        // Only an administrator may enter a key.
        let (status, _) = put_json_as(&app, Some(&developer), &key_uri, serde_json::json!({"value": first})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(stored_id().await.is_none(), "a refused request stores nothing");

        // Entering it: the answer is a name and a version, never the value.
        let (status, entered) = put_json_as(&app, Some(&admin), &key_uri, serde_json::json!({"value": first})).await;
        assert_eq!(status, StatusCode::OK, "got {entered}");
        assert_eq!((entered["name"].as_str(), entered["version"].as_i64()), (Some("openai-key"), Some(1)));
        assert!(!entered.to_string().contains(first));
        let first_id = stored_id().await.expect("registered");
        assert_eq!(resolve(first_id).await.unwrap(), first, "the key really is in the SecretStore");

        // A provider can point at it; one that points at a key nobody entered is refused.
        let provider = |secret: &str| serde_json::json!({"display_name": "OpenAI", "kind": "openai-compatible", "base_url": "https://api.example.com/v1", "secret_ref": {"store": "platform", "name": secret, "version": 1}, "external": true, "enabled": true});
        let (status, refused) = post_json_as(&app, Some(&admin), &catalog_uri, serde_json::json!({"kind": "provider", "slug": "openai", "body": provider("typo-key")})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "got {refused}");
        let (status, created) = post_json_as(&app, Some(&admin), &catalog_uri, serde_json::json!({"kind": "provider", "slug": "openai", "body": provider("openai-key")})).await;
        assert_eq!(status, StatusCode::CREATED, "got {created}");

        // Nothing that reads the catalog returns the value.
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        let (_, listed) = get_json_as(&app, Some(&admin), &format!("/orgs/{}/model-catalog-secrets", org.as_uuid())).await;
        let (_, entity) = get_json_as(&app, Some(&admin), &entity_uri).await;
        let (_, history) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/history")).await;
        for (label, body) in [("secret list", &listed), ("entity", &entity), ("history", &history), ("create response", &created)] {
            assert!(!body.to_string().contains(first), "{label} must not contain the key: {body}");
        }
        assert_eq!(listed.as_array().unwrap().len(), 1);

        // Rotation: a higher version, the new value in the store, the old one gone.
        let (status, rotated) = put_json_as(&app, Some(&admin), &key_uri, serde_json::json!({"value": second})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rotated["version"], 2);
        let second_id = stored_id().await.unwrap();
        assert_ne!(first_id, second_id);
        assert_eq!(resolve(second_id).await.unwrap(), second);
        assert!(resolve(first_id).await.is_err(), "the rotated-out value must not remain in the store");

        // Revocation: the key can no longer be resolved.
        let (status, _) = delete_as(&app, Some(&developer), &key_uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = delete_as(&app, Some(&admin), &key_uri).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(stored_id().await.is_none());
        assert!(resolve(second_id).await.is_err(), "a revoked key must not be resolvable");

        // The audit trail: who set, rotated, revoked -- and no value anywhere in it.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id")
            .bind(events::MODEL_CATALOG_CHANGED_TOPIC)
            .bind(org.as_uuid())
            .fetch_all(&pool)
            .await
            .unwrap();
        let trail: Vec<(String, String)> = rows.iter().filter(|(p,)| p["kind"] == "secret").map(|(p,)| (p["action"].as_str().unwrap().to_owned(), p["actor"].as_str().unwrap().to_owned())).collect();
        assert_eq!(trail.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), vec!["secret_set", "secret_rotated", "secret_revoked"], "{trail:?}");
        assert!(trail.iter().all(|(_, actor)| actor == "admin-k"));
        let everything = serde_json::to_string(&rows).unwrap();
        assert!(!everything.contains(first) && !everything.contains(second), "the audit trail must not hold a key");
    }

    /// D17: the controller's catalog document carries profiles with an image *digest* -- exactly what a profile no longer is. The import never
    /// writes a profile; it does not refuse the whole document for them either: providers, deployments and the runtimes of profiles that exist
    /// load, and what did not arrive is listed under `skipped` with the reason (a profile of the file, a runtime whose profile is not in the
    /// catalog), so the operator does not take a missing profile for a loaded one.
    #[tokio::test]
    async fn importing_a_catalog_skips_its_profiles_reports_them_and_loads_the_rest() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Import Org", common::OrgSlug::new(format!("imp_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "importer", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "importer").await;
        let s = Uuid::new_v4().simple().to_string();
        // A profile the organization already has (made on the models page, on an image of the catalog).
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let existing = format!("made-by-hand-{s}");
        state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, &existing, &serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256}), "test").await.unwrap();
        let catalog = state.model_catalog.clone();
        let app = build_app(state);
        let import_uri = format!("/orgs/{}/model-catalog/import", org.as_uuid());
        let profile = |id: &str| serde_json::json!({"id": id, "version": 1, "ready": true, "capabilities": ["mvp"], "allowed_tools": [], "isolation": "standard", "image_digest": "localhost/registry/worker@sha256:aaa", "service_account": "managed-agent-worker", "cpu_limit": "2", "memory_limit": "8Gi", "deadline_seconds": 1800, "max_model_rounds": 32, "max_tool_calls": 256});
        let runtime = |profile: &str| serde_json::json!({"profile_id": profile, "profile_version": 1, "role": "coding", "deployment_id": format!("qwen-coder-{s}"), "deployment_version": 1, "priority": 100, "max_concurrency": 1, "allowed_networks": ["platform-api"]});
        let stand = serde_json::json!({
            "profiles": [profile(&format!("stand-coding-worker-{s}")), profile(&existing)],
            "deployments": [
                {"id": format!("qwen-coder-{s}"), "version": 1, "provider": "openai-compatible", "model_id": "qwen2.5-coder:1.5b-instruct", "base_url": "http://qwen-ollama.platform-dev.svc:11434/v1", "compatibility_profile": "ollama-json-content-v1", "credential_ref": {"store": "kubernetes", "name": "qwen-key", "version": 1}, "ready": true, "max_concurrency": 1}
            ],
            "runtimes": [runtime(&format!("stand-coding-worker-{s}")), runtime(&existing)],
            "assignments": []
        });
        let post = |body: serde_json::Value| {
            let app = app.clone();
            let (uri, auth) = (import_uri.clone(), admin.clone());
            async move {
                let request = Request::builder().method("POST").uri(uri).header("authorization", auth).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };
        let (status, summary) = post(stand.clone()).await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        let list = |name: &str| summary[name].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let (created, skipped) = (list("created"), list("skipped"));
        assert!(created.iter().any(|c| c.starts_with("deployment/")), "the deployment loads: {summary}");
        assert!(created.iter().any(|c| c.starts_with("provider/")), "the provider loads: {summary}");
        assert!(created.iter().any(|c| c.starts_with("runtime/") && c.contains(&existing)), "the runtime of a profile that exists loads: {summary}");
        assert!(skipped.iter().any(|c| c.starts_with(&format!("profile/stand-coding-worker-{s}")) && c.contains("image digest")), "a profile of the file is reported, with the reason: {summary}");
        assert!(skipped.iter().any(|c| c.starts_with(&format!("profile/{existing}"))), "even a profile that exists is not written from the digest: {summary}");
        assert!(skipped.iter().any(|c| c.starts_with("runtime/") && c.contains(&format!("stand-coding-worker-{s}")) && c.contains("not in the catalog")), "a runtime without its profile is reported: {summary}");
        assert!(!created.iter().chain(list("updated").iter()).any(|c| c.starts_with("profile/")), "nothing about a profile is written by the import: {summary}");
        let profiles = catalog.list(Some(org.as_uuid()), Some(metadata::CatalogKind::Profile)).await.unwrap();
        assert_eq!(profiles.len(), 1, "the one profile made by hand, untouched: {profiles:?}");
        assert_eq!(profiles[0].version, 1);
        // A second run changes nothing and reports the same skips.
        let (status, again) = post(stand).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert!(again["created"].as_array().unwrap().is_empty(), "{again}");
        assert_eq!(again["skipped"].as_array().unwrap().len(), skipped.len(), "{again}");
        // A document without a profile is as it was.
        let (status, _) = post(serde_json::json!({"profiles": [], "deployments": [], "runtimes": [], "assignments": []})).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// `model-provider-admin` task 5.1 (REQ-MPA-005): a deployment is enabled only
    /// after its configuration has passed a real probe (list, stream, call a
    /// tool); a model that merely chats does not pass; editing the model resets
    /// the check; and accepting the risk is a recorded decision.
    #[tokio::test]
    async fn a_deployment_is_enabled_only_after_it_passes_verification_or_the_risk_is_accepted_on_record() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        // A model server that can be told to behave (call the tool) or only chat.
        let can_call = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let chat_hits = Arc::new(AtomicUsize::new(0));
        let model_app = {
            let (can_call, hits) = (can_call.clone(), hits.clone());
            let (hits_models, hits_chat, chat_count) = (hits.clone(), hits, chat_hits.clone());
            Router::new()
                .route("/v1/models", axum::routing::get(move || { let h = hits_models.clone(); async move { h.fetch_add(1, Ordering::SeqCst); axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}, {"id": "qwen-b"}]})) } }))
                .route("/v1/chat/completions", axum::routing::post(move || {
                    let (call, h, chat_count) = (can_call.clone(), hits_chat.clone(), chat_count.clone());
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        chat_count.fetch_add(1, Ordering::SeqCst);
                        let reports_usage = call.load(Ordering::SeqCst);
                        let delta = if reports_usage { serde_json::json!({"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]}) } else { serde_json::json!({"content": "Sure! ping"}) };
                        let mut payload = serde_json::json!({"choices": [{"delta": delta}]});
                        if reports_usage { payload["usage"] = serde_json::json!({"prompt_tokens":1,"completion_tokens":2}); }
                        ([("content-type", "text/event-stream")], format!("data: {}\n\ndata: [DONE]\n\n", payload))
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Verify Org", common::OrgSlug::new(format!("verify_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-v", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-v", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-v").await;
        let developer = authenticated_as(&pool, "dev-v").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let provider = serde_json::json!({"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true});
        let deployment = |model: &str, enabled: bool| serde_json::json!({"provider": "verify-provider", "model_id": model, "compatibility_profile": "openai-chat-completions-v1", "capabilities": ["tool_calling"], "max_concurrency": 1, "enabled": enabled});

        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": "verify-provider", "body": provider})).await;
        assert_eq!(status, StatusCode::CREATED);
        // A new deployment cannot be created already enabled: nothing has checked it.
        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "verify-dep", "body": deployment("qwen-a", true)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "verify-dep", "body": deployment("qwen-a", false)})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["id"].as_str().unwrap().to_owned();
        let entity_uri = format!("/model-catalog/{id}");
        let verify_uri = format!("{entity_uri}/verify");
        let enable = |version: i64, model: &str, accept: bool| serde_json::json!({"expected_version": version, "body": deployment(model, true), "accept_unverified": accept, "reason": "the stand is a test bench"});

        // Enabling without a check is refused.
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(1, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // A developer cannot make the server call out, and no call is made.
        let before = hits.load(Ordering::SeqCst);
        let (status, _) = post_json_as(&app, Some(&developer), &verify_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(hits.load(Ordering::SeqCst), before, "a refused request must not reach the provider");

        // A model that only chats: listed and streaming, but it does not call the tool.
        let (status, result) = post_json_as(&app, Some(&admin), &verify_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["ok"], false, "{result}");
        let tool = result["checks"].as_array().unwrap().iter().find(|c| c["name"] == "tool_call").unwrap();
        assert_eq!(tool["ok"], false, "{tool}");
        let unknown_diagnostics: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND request_state = 'unknown'")
            .bind(Uuid::parse_str(&id).unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(unknown_diagnostics, 1, "verification without complete provider usage leaves a durable unknown event, even when quota is disabled");
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(1, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a failed check does not allow enabling");

        // The model now calls the tool: verified, and enabling works.
        can_call.store(true, Ordering::SeqCst);
        let (_, result) = post_json_as(&app, Some(&admin), &verify_uri, serde_json::json!({})).await;
        assert_eq!(result["ok"], true, "{result}");
        let (status, enabled) = put_json_as(&app, Some(&admin), &entity_uri, enable(1, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::OK, "{enabled}");
        assert_eq!(enabled["version"], 2);
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/verification")).await;
        assert_eq!(standing["ok"], true);

        // Disabling is always allowed, and enabling again needs no new check: the configuration is what was verified.
        let (status, disabled) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 2, "body": deployment("qwen-a", false)})).await;
        assert_eq!(status, StatusCode::OK, "{disabled}");
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(3, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::OK);

        // Editing the model resets the check: the old result no longer applies.
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(4, "qwen-b", false)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a new model needs a new verification");
        let (status, retargeted) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 4, "body": deployment("qwen-b", false)})).await;
        assert_eq!(status, StatusCode::OK, "{retargeted}");
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/verification")).await;
        assert!(standing.is_null(), "no verification stands for the new model: {standing}");

        // Accepting the risk is allowed, recorded, and visible.
        let (status, accepted) = put_json_as(&app, Some(&admin), &entity_uri, enable(5, "qwen-b", true)).await;
        assert_eq!(status, StatusCode::OK, "{accepted}");
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/verification")).await;
        assert_eq!((standing["accepted_by"].as_str(), standing["accepted_reason"].as_str()), (Some("admin-v"), Some("the stand is a test bench")));

        let mut budget_body = deployment("qwen-a", false);
        budget_body["token_limit"] = serde_json::json!(1000);
        budget_body["token_window_seconds"] = serde_json::json!(3600);
        budget_body["max_output_tokens"] = serde_json::json!(20);
        let (status, budget_deployment) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind":"deployment","slug":"verify-budget","body":budget_body.clone()})).await;
        assert_eq!(status, StatusCode::CREATED, "{budget_deployment}");
        let budget_id = budget_deployment["id"].as_str().unwrap();
        let budget_uri = format!("/model-catalog/{budget_id}/verify");
        let (status, budget_verified) = post_json_as(&app, Some(&admin), &budget_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{budget_verified}");
        assert_eq!(budget_verified["usage_confirmed"], true, "the scripted endpoint reports complete factual usage");
        assert_eq!((budget_verified["input_tokens"].as_i64(), budget_verified["output_tokens"].as_i64()), (Some(1), Some(2)));
        let known_diagnostics: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND request_state = 'known'")
            .bind(Uuid::parse_str(budget_id).unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(known_diagnostics, 1, "a diagnostic call is finalized in its deployment ledger");
        let chat_calls_before_denial = chat_hits.load(Ordering::SeqCst);
        // 20 is the response limit: a limit below it is refused at save (REQ-PLW-020), so the budget is lowered to it, which no diagnostic request fits.
        budget_body["token_limit"] = serde_json::json!(20);
        let (status, lowered) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{budget_id}"), serde_json::json!({"expected_version":1,"body":budget_body})).await;
        assert_eq!(status, StatusCode::OK, "{lowered}");
        let (status, denied) = post_json_as(&app, Some(&admin), &budget_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "the verification result reports an admission denial: {denied}");
        assert!(denied["checks"].as_array().unwrap().iter().any(|check| check["name"] == "request_too_large" && check["ok"] == false), "{denied}");
        assert_eq!((denied["request_sent"].as_bool(), denied["not_sent"]["code"].as_str()), (Some(false), Some("request_too_large")), "the answer says the model request was not sent: {denied}");
        assert_eq!(chat_hits.load(Ordering::SeqCst), chat_calls_before_denial, "an exhausted diagnostic budget denies before the billable chat request");
        // REQ-PLW-021: the refused request is not a verdict; the standing verification of the same configuration is still the passed one.
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{budget_id}/verification")).await;
        assert_eq!((standing["ok"].as_bool(), standing["usage_confirmed"].as_bool()), (Some(true), Some(true)), "a budget denial does not replace the passed verification: {standing}");
        // A changed response limit is another configuration: the passed verification does not carry over, and risk acceptance cannot enable a quota without it.
        budget_body["enabled"] = serde_json::json!(true);
        budget_body["max_output_tokens"] = serde_json::json!(19);
        let (status, blocked_enable) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{budget_id}"), serde_json::json!({"expected_version":2,"body":budget_body,"accept_unverified":true,"reason":"test"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "risk acceptance cannot bypass required quota usage verification: {blocked_enable}");

        // The trail: the failed and the passing check, the override.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let actions: Vec<&str> = rows.iter().filter_map(|(p,)| p["action"].as_str()).collect();
        for wanted in ["verification_failed", "verified", "verification_overridden"] {
            assert!(actions.contains(&wanted), "{wanted} missing from {actions:?}");
        }
    }

    /// Migrations 0142 and 0143 reached master as the text of a git error ("fatal: path ...
    /// exists on disk, but not in 'HEAD'"), and the server stopped at start. What the
    /// dispatch code reads and writes must exist in a database built from the changelog.
    #[tokio::test]
    async fn the_dispatch_explanation_migrations_build_what_the_controller_endpoints_use() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
        let column: Option<(String,)> = sqlx::query_as("SELECT data_type FROM information_schema.columns WHERE table_name = 'managed_job_intent' AND column_name = 'selection_explanation'").fetch_optional(&state.db_pool).await.unwrap();
        assert_eq!(column.map(|c| c.0).as_deref(), Some("jsonb"), "managed_job_intent.selection_explanation");
        let columns: Vec<(String,)> = sqlx::query_as("SELECT column_name FROM information_schema.columns WHERE table_name = 'managed_dispatch_evaluation' ORDER BY column_name").fetch_all(&state.db_pool).await.unwrap();
        let names: Vec<&str> = columns.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(names, ["created_at", "dedup_key", "explanation", "repo_id", "state", "task_id", "updated_at"], "managed_dispatch_evaluation");
        // The upsert the endpoint runs conflicts on (repo_id, task_id, dedup_key): that key must be unique.
        let unique: (i64,) = sqlx::query_as("SELECT count(*) FROM pg_indexes WHERE tablename = 'managed_dispatch_evaluation' AND indexdef ILIKE '%UNIQUE%(repo_id, task_id, dedup_key)%'").fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(unique.0, 1, "the primary key must be (repo_id, task_id, dedup_key)");
    }

    /// `agent-authored-proposal` task 3.2 (REQ-AAP-008): a deployment is admitted to
    /// the `propose` role by writing a valid proposal for the fixture conversation,
    /// not by answering `GET /models`. The admission stands for one configuration,
    /// and the feed carries a `propose` runtime only while it stands.
    #[tokio::test]
    async fn a_deployment_is_admitted_to_propose_by_its_own_proposal_and_the_feed_follows() {
        use agent_controller_core::{DispatchCatalog, ProfileRole};
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        let writes = Arc::new(AtomicBool::new(false));
        let rate_limited = Arc::new(AtomicBool::new(false));
        let chats = Arc::new(AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let model_app = {
            let (writes, rate_limited, chats, bodies) = (writes.clone(), rate_limited.clone(), chats.clone(), bodies.clone());
            Router::new()
                .route("/v1/models", axum::routing::get(|| async { axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}, {"id": "qwen-b"}]})) }))
                .route("/v1/chat/completions", axum::routing::post(move |axum::Json(request): axum::Json<serde_json::Value>| {
                    let (writes, rate_limited, chats, bodies) = (writes.clone(), rate_limited.clone(), chats.clone(), bodies.clone());
                    async move {
                        chats.fetch_add(1, Ordering::SeqCst);
                        bodies.lock().unwrap().push(request);
                        if rate_limited.load(Ordering::SeqCst) {
                            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")], "rate limited").into_response();
                        }
                        let body = if writes.load(Ordering::SeqCst) { crate::model_verify::tests::native_call(&crate::model_verify::tests::valid_arguments()) } else { format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": "Sure, here is a plan."}}]})) };
                        ([("content-type", "text/event-stream")], body).into_response()
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Admit Org", common::OrgSlug::new(format!("adm_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-p", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-p", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-p").await;
        let developer = authenticated_as(&pool, "dev-p").await;
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string();
        let deployment = |model: &str| serde_json::json!({"provider": "adm-provider", "model_id": model, "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false, "skills": {"max_chars": 4000, "form": "native", "notes": "NOTE-FROM-THE-DEPLOYMENT-SETTINGS"}});
        let make = |kind: &'static str, slug: String, body: serde_json::Value| {
            let (app, admin, uri) = (app.clone(), admin.clone(), uri.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body})).await;
                assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
                created
            }
        };
        make("provider", "adm-provider".into(), serde_json::json!({"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})).await;
        make("profile", format!("prop-p-{s}"), serde_json::json!({"display_name": "Propose worker", "purpose": "Write OpenSpec proposals", "ready": true, "capabilities": ["propose"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})).await;
        let created = make("deployment", "adm-dep".into(), deployment("qwen-a")).await;
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        make("runtime", format!("rt-p-{s}"), serde_json::json!({"profile_id": format!("prop-p-{s}"), "profile_version": 1, "role": "propose", "deployment": "adm-dep", "priority": 100, "max_concurrency": 1, "allowed_networks": [], "enabled": true})).await;
        let admit_uri = format!("{entity_uri}/verify-propose");
        let standing_uri = format!("{entity_uri}/propose-admission");

        let feed = || {
            let (app, admin) = (app.clone(), admin.clone());
            async move {
                let response = app.oneshot(Request::builder().uri("/agent-catalog").header("authorization", admin).body(Body::empty()).unwrap()).await.unwrap();
                let etag = response.headers().get("etag").unwrap().to_str().unwrap().to_owned();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (DispatchCatalog::from_json(&bytes).unwrap(), etag)
            }
        };
        let propose_runtimes = |catalog: &DispatchCatalog| catalog.runtimes.iter().filter(|r| r.role == ProfileRole::Propose).count();

        // Not checked yet: no propose runtime in the feed, and none of another role in its place.
        let (catalog, etag_before) = feed().await;
        assert_eq!((propose_runtimes(&catalog), catalog.runtimes.len()), (0, 0));

        // A developer cannot make the server call the model.
        let (status, _) = post_json_as(&app, Some(&developer), &admit_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(chats.load(Ordering::SeqCst), 0, "a refused request must not reach the model");

        // A model that answers and chats, but writes no proposal, is not admitted; its words are shown.
        let (status, refused) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{refused}");
        assert_eq!(refused["admitted"], false, "{refused}");
        assert_eq!((refused["passed"].as_u64(), refused["required"].as_u64()), (Some(0), Some(3)), "{refused}");
        assert_eq!(chats.load(Ordering::SeqCst), 2, "the first prose answer gets one production nudge before the failed attempt ends");
        // How the model is coached is the deployment's own setting: its notes reach the check.
        let system = bodies.lock().unwrap()[0]["messages"][0]["content"].as_str().unwrap().to_owned();
        assert!(system.contains("NOTE-FROM-THE-DEPLOYMENT-SETTINGS"), "{system}");
        assert!(refused["diagnostic"]["response_text"].as_str().is_some_and(|text| text.contains("here is a plan")), "the POST response should show the bounded model transcript: {refused}");
        let (_, refused_standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert!(refused_standing.get("diagnostic").is_none(), "the GET standing admission must not return transient model output: {refused_standing}");
        assert!(!refused_standing.to_string().contains("here is a plan"), "model output must not be persisted in admission history: {refused_standing}");
        assert_eq!(feed().await.0.runtimes.len(), 0, "a failed check admits nothing");

        // A model that writes a valid proposal is admitted, and the feed carries the runtime under a new tag.
        writes.store(true, Ordering::SeqCst);
        let (_, admitted) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({})).await;
        assert_eq!(admitted["admitted"], true, "{admitted}");
        assert_eq!((admitted["passed"].as_u64(), admitted["required"].as_u64()), (Some(3), Some(3)), "all three checks must pass: {admitted}");
        // The number of checks is a request setting, bounded.
        let (_, once) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({"attempts": 1})).await;
        assert_eq!((once["passed"].as_u64(), once["required"].as_u64()), (Some(1), Some(1)), "{once}");
        let (_, capped) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({"attempts": 99})).await;
        assert_eq!(capped["required"].as_u64(), Some(5), "{capped}");
        let (_, admitted) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({})).await;
        assert_eq!(admitted["required"].as_u64(), Some(3), "the default is three: {admitted}");
        let (_, standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert_eq!((standing["admitted"].as_bool(), standing["passed"].as_u64(), standing["required"].as_u64()), (Some(true), Some(3), Some(3)), "{standing}");
        let (catalog, etag_after) = feed().await;
        assert_eq!(propose_runtimes(&catalog), 1);
        assert_ne!(etag_before, etag_after, "an admission changes what is served, so it changes the tag");

        // A transient provider outage cannot revoke a standing admission.
        rate_limited.store(true, Ordering::SeqCst);
        let chats_before_outage = chats.load(Ordering::SeqCst);
        let (_, unavailable) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({"attempts": 1})).await;
        assert_eq!(chats.load(Ordering::SeqCst) - chats_before_outage, 3, "a transient response is retried at most twice");
        assert_eq!(unavailable["status"], "temporarily_unavailable", "{unavailable}");
        assert_eq!(unavailable["admitted"], true, "the prior admission remains active: {unavailable}");
        let (_, standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert_eq!((standing["status"].as_str(), standing["admitted"].as_bool()), (Some("temporarily_unavailable"), Some(true)), "{standing}");
        assert_eq!(propose_runtimes(&feed().await.0), 1, "provider trouble cannot remove an admitted runtime");
        rate_limited.store(false, Ordering::SeqCst);

        // Editing the deployment withdraws the admission: the old result was for another configuration.
        let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": deployment("qwen-b")})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (_, standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert!(standing.is_null(), "no admission stands for the edited deployment: {standing}");
        assert_eq!(feed().await.0.runtimes.len(), 0);
    }

    /// `model-provider-admin` task 4.2 (REQ-MPA-006): who may use a worker profile.
    /// An assignment reaches only what its organization owns, the feed carries it
    /// in the controller's own type, and the controller's own dispatch honours it:
    /// the first assignment closes the catalog to everything unassigned, and a
    /// deny beats an allow.
    #[tokio::test]
    async fn assignments_are_scoped_to_the_organization_and_the_controller_dispatch_honours_them() {
        use agent_controller_core::{DispatchCatalog, DispatchRequest, IsolationClass, ProfileRole, TaskRequirements};
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org, other) = (common::OrgId::generate(), common::OrgId::generate());
        for (o, name) in [(org, "Assign Org"), (other, "Assign Other")] {
            state.organizations.create_organization(o, None, name, common::OrgSlug::new(format!("asg_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org, "assigner", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, other, "assigner", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "assigner").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let (repo_mine, repo_theirs) = (RepoId::generate(), RepoId::generate());
        for (repo, owner) in [(repo_mine, org), (repo_theirs, other)] {
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(format!("asg-{}", Uuid::new_v4().simple())).unwrap(), Some(owner.as_uuid()), "/tmp/unused").await.unwrap();
        }
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let other_image = seed_image(&state.model_catalog, other.as_uuid()).await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (explore_profile, coding_profile) = (format!("explore-p-{s}"), format!("coding-p-{s}"));
        let profile = |cap: &str| serde_json::json!({"display_name": format!("{cap} worker"), "purpose": format!("Run {cap} tasks"), "ready": true, "capabilities": [cap], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256});
        let provider_slug = format!("prov-{s}");
        let make = |kind: &'static str, slug: String, body: serde_json::Value| {
            let (app, admin, uri) = (app.clone(), admin.clone(), uri.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
                assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            }
        };
        make("profile", explore_profile.clone(), profile("explore")).await;
        make("profile", coding_profile.clone(), profile("coding")).await;
        make("provider", provider_slug.clone(), serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})).await;
        make("deployment", format!("dep-{s}"), serde_json::json!({"provider": provider_slug, "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})).await;
        for (slug, profile_id, role) in [(format!("rt-e-{s}"), &explore_profile, "explore"), (format!("rt-c-{s}"), &coding_profile, "coding")] {
            make("runtime", slug, serde_json::json!({"profile_id": profile_id, "profile_version": 1, "role": role, "deployment": format!("dep-{s}"), "priority": 100, "max_concurrency": 1, "allowed_networks": [], "enabled": true})).await;
        }
        // A controller principal can see more than one organization. The
        // unassigned development catalog must still keep worker profiles in
        // their owning organization when selecting for a repository.
        let other_uri = format!("/orgs/{}/model-catalog", other.as_uuid());
        let (other_profile, other_provider) = (format!("foreign-p-{s}"), format!("foreign-prov-{s}"));
        let (app_for_other, admin_for_other) = (app.clone(), admin.clone());
        let make_other = |kind: &'static str, slug: String, body: serde_json::Value| {
            let (app, admin, uri) = (app_for_other.clone(), admin_for_other.clone(), other_uri.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
                assert_eq!(status, StatusCode::CREATED, "foreign {kind} {slug}: {created}");
            }
        };
        make_other("profile", other_profile.clone(), serde_json::json!({"display_name": "Foreign explore worker", "purpose": "Run explore tasks", "ready": true, "capabilities": ["explore"], "isolation": "standard", "image": other_image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})).await;
        make_other("provider", other_provider.clone(), serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})).await;
        make_other("deployment", format!("foreign-dep-{s}"), serde_json::json!({"provider": other_provider, "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})).await;
        make_other("runtime", format!("foreign-rt-{s}"), serde_json::json!({"profile_id": other_profile, "profile_version": 1, "role": "explore", "deployment": format!("foreign-dep-{s}"), "priority": 1000, "max_concurrency": 1, "allowed_networks": [], "enabled": true})).await;
        // agent-coding-iteration REQ-ACI-024: this test is about assignment
        // scoping, not about the coding admission fixture itself (that has
        // its own tests, `model_verify::tests`), so the deployment's
        // admission is set up directly rather than through the real probe.
        {
            let (deployment_id, deployment_body): (Uuid, serde_json::Value) =
                sqlx::query_as("SELECT e.id, v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.slug = $2")
                    .bind(org.as_uuid()).bind(format!("dep-{s}")).fetch_one(&pool).await.unwrap();
            let provider_body: serde_json::Value =
                sqlx::query_scalar("SELECT v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version WHERE e.org_id = $1 AND e.kind = 'provider' AND e.slug = $2")
                    .bind(org.as_uuid()).bind(&provider_slug).fetch_one(&pool).await.unwrap();
            let hash = model_catalog::verification_hash(&deployment_body, &provider_body);
            sqlx::query("INSERT INTO catalog_role_admission (entity_id, config_hash, role, ok, problems, checked_by, required, passed, status) VALUES ($1, $2, 'coding', true, '[]', 'test', 1, 1, 'admitted')")
                .bind(deployment_id).bind(&hash).execute(&pool).await.unwrap();
        }

        let feed = || {
            let (app, admin) = (app.clone(), admin.clone());
            async move {
                let response = app.oneshot(Request::builder().uri("/agent-catalog").header("authorization", admin).body(Body::empty()).unwrap()).await.unwrap();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                DispatchCatalog::from_json(&bytes).unwrap()
            }
        };
        let dispatch = |catalog: &DispatchCatalog, role: ProfileRole, cap: &str, repo: RepoId| {
            catalog.dispatch(&DispatchRequest {
                repo_id: repo.as_uuid().to_string(),
                organization_id: Some(org.as_uuid().to_string()),
                role,
                requirements: TaskRequirements { required_capabilities: vec![cap.into()], optional_capabilities: vec![], minimum_isolation: IsolationClass::Standard },
                in_flight: std::collections::BTreeMap::new(),
            })
        };
        let assignment = |profile_id: &str, scope_kind: &str, scope_id: Uuid, effect: &str| serde_json::json!({"profile_id": profile_id, "profile_version": 1, "scope": {"kind": scope_kind, "id": scope_id.to_string()}, "effect": effect, "enabled": true});

        // No assignments: development mode remains open within each profile's owning organization.
        let catalog = feed().await;
        assert!(catalog.assignments.is_empty());
        assert!(dispatch(&catalog, ProfileRole::Explore, "explore", repo_mine).is_ok());
        let selected = dispatch(&catalog, ProfileRole::Explore, "explore", repo_mine).unwrap();
        assert_eq!(selected.profile.id, explore_profile);
        assert_eq!(selected.runtime.organization_id, Some(org.as_uuid().to_string()), "an unassigned catalog may not dispatch a runtime owned by another organization");
        assert!(dispatch(&catalog, ProfileRole::Coding, "coding", repo_mine).is_ok());

        // Refused: reaching outside the organization, a stale profile version, nonsense, a non-administrator.
        for (label, body) in [
            ("a repository of another organization", assignment(&explore_profile, "repository", repo_theirs.as_uuid(), "allow")),
            ("another organization", assignment(&explore_profile, "organization", other.as_uuid(), "allow")),
            ("a profile that does not exist", assignment("no-such-profile", "organization", org.as_uuid(), "allow")),
            ("a bad effect", assignment(&explore_profile, "organization", org.as_uuid(), "maybe")),
        ] {
            let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": body})).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {refused}");
        }
        let mut stale = assignment(&explore_profile, "organization", org.as_uuid(), "allow");
        stale["profile_version"] = serde_json::json!(7);
        assert_eq!(post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": stale})).await.0, StatusCode::BAD_REQUEST, "an assignment names the profile's current version");
        assert_eq!(post_json_as(&app, Some(&developer), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": assignment(&explore_profile, "organization", org.as_uuid(), "allow")})).await.0, StatusCode::FORBIDDEN);
        assert!(feed().await.assignments.is_empty(), "refused requests wrote nothing");

        // Allow the explore profile for one repository.
        let (status, allow) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": assignment(&explore_profile, "repository", repo_mine.as_uuid(), "allow")})).await;
        assert_eq!(status, StatusCode::CREATED, "{allow}");
        assert!(allow["slug"].as_str().unwrap().starts_with(&explore_profile), "an assignment is named by what it says: {allow}");
        let catalog = feed().await;
        assert_eq!(catalog.assignments.len(), 1);
        assert!(dispatch(&catalog, ProfileRole::Explore, "explore", repo_mine).is_ok(), "the assigned profile is dispatched for its repository");
        assert!(dispatch(&catalog, ProfileRole::Coding, "coding", repo_mine).is_err(), "the first assignment closes the catalog: an unassigned profile is no longer dispatched");

        // A deny for the whole organization beats the repository's allow.
        let (status, deny) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": assignment(&explore_profile, "organization", org.as_uuid(), "deny")})).await;
        assert_eq!(status, StatusCode::CREATED, "{deny}");
        assert!(dispatch(&feed().await, ProfileRole::Explore, "explore", repo_mine).is_err(), "a deny wins");

        // Disabling the deny lifts it; disabling the allow empties the list, and the catalog is open again.
        let deny_id = deny["id"].as_str().unwrap();
        let mut off = assignment(&explore_profile, "organization", org.as_uuid(), "deny");
        off["enabled"] = serde_json::json!(false);
        let (status, _) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{deny_id}"), serde_json::json!({"expected_version": 1, "body": off})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(dispatch(&feed().await, ProfileRole::Explore, "explore", repo_mine).is_ok());
    }

    /// `model-provider-admin` task 2.2 (REQ-MPA-003, REQ-APA-006): the plaintext of
    /// a provider key leaves the SecretStore only for a live run of a repository
    /// of the deployment's own organization, only to an administrator of it, and
    /// every resolution is on record -- with the run, never with the value.
    #[tokio::test]
    async fn deployment_usage_rest_is_authenticated_idempotent_and_run_scoped() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Usage Org", common::OrgSlug::new(format!("usage_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org_id, "usage-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "other-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("usage-{}", Uuid::new_v4().simple())).await;
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id.as_uuid()).bind(format!("usage-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "usage-agent".into(),
            token_kind: "agent".into(), harness: "codex".into(), provider: Some("openai-compatible".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None,
            deployment_id: Some(format!("usage-{}", deployment_id.simple())),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        let scope = auth::pat::AgentScope {
            repo_ids: Some(vec![repo_id]), path_globs: None,
            tool_allowlist: Some(vec!["record_agent_run_usage".into()]), agent_run_id: None,
            mcp_connections: None,
        };
        let grant = auth::pat::create_agent_scoped_for_run(&pool, "usage-agent", "usage run", None, scope, run_id).await.unwrap();
        let owner = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", grant.token)));
        let owner_mcp = format!("Bearer {}", grant.token);
        let other = authenticated_as(&pool, "other-agent").await;
        for request_key in ["req-1", "req-2", "req-3"] {
            state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id, subject: "usage-agent".into(),
                request_key: request_key.into(), origin: "propose".into(), estimated_input_tokens: 20, max_output_tokens: None,
            }, None, None).await.unwrap().expect("usage test request was admitted");
        }
        let app = build_app(state);
        let path = format!("/repos/{}/agent-runs/{run_id}/usage", repo_id.as_uuid());
        let body = serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":0, "output_tokens":15, "request_outcome":"success"});
        let (status, first) = post_json_as(&app, Some(&owner), &path, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "the receipt finalizes its pre-existing admission: {first}");
        assert_eq!(first["deployment_catalog_entity_id"], deployment_id.to_string());
        assert_eq!(first["is_unknown"], false, "known zero input is valid usage");
        let (status, repeated) = post_json_as(&app, Some(&owner), &path, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(repeated["id"], first["id"]);
        assert_eq!(repeated["created"], false);
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":1, "output_tokens":15, "request_outcome":"success"})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":0, "output_tokens":15, "request_outcome":"transient_failure"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "a duplicate key cannot rewrite the typed outcome");
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-2", "origin":"propose", "input_tokens":12, "request_outcome":"transient_failure"})).await;
        assert_eq!(status, StatusCode::OK);
        let partial_unknown: bool = sqlx::query_scalar("SELECT is_unknown FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'req-2'")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert!(partial_unknown, "partial usage is retained as unknown, not zero");
        let session_id = mcp_initialize(&app).await;
        let mcp_report = mcp_call_tool(&app, &session_id, Some(&owner_mcp), "record_agent_run_usage", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": run_id, "request_key": "req-3", "origin": "propose",
            "input_tokens": 2, "output_tokens": 3, "request_outcome": "permanent_failure"
        })).await;
        assert!(mcp_report["result"]["structuredContent"].is_object(), "MCP usage tool reports a durable ledger event: {mcp_report}");
        assert_eq!(mcp_report["result"]["structuredContent"]["created"], false, "MCP finalized an existing reservation");
        let outcomes: Vec<(String,)> = sqlx::query_as("SELECT request_outcome FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY request_key")
            .bind(deployment_id).fetch_all(&pool).await.unwrap();
        assert_eq!(outcomes, vec![("success".into(),), ("transient_failure".into(),), ("permanent_failure".into(),)]);
        let (status, _) = post_json_as(&app, Some(&other), &path, serde_json::json!({"request_key":"req-4", "origin":"propose", "input_tokens":1, "output_tokens":1, "request_outcome":"success"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "another subject cannot report against this run");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 3, "same-key retries and refusals do not create additional ledger events");
    }

    /// REQ-ACI-028 (task 4.1): a paused deployment holds its intents back before any claim: their lease is refused, an
    /// intent on another deployment is not held, and the held one is leased once the pause is over.
    #[tokio::test]
    async fn a_paused_deployment_holds_its_intents_back_before_the_claim() -> Result<(), Box<dyn std::error::Error>> {
        let _sweep = GLOBAL_INTENT_SWEEP.lock().await;
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Deployment Pause Org", common::OrgSlug::new(format!("deployment_pause_{}", Uuid::new_v4().simple()))?).await?;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await?;
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("deployment-pause-{}", Uuid::new_v4().simple()))?, Some(org_id.as_uuid()), "/tmp/unused").await?;
        let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "deployment pause", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await?;
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let base = format!("/repos/{repo_id}/managed-job-intents");
        let paused = Uuid::new_v4();
        let free = Uuid::new_v4();
        let (status, held) = post_json_as(&app, Some(&controller), &base, serde_json::json!({
            "dedup_key":"pause-held", "task_id":task.id, "profile_id":"coding", "profile_version":1, "deployment_catalog_entity_id":paused
        })).await;
        assert!(status.is_success(), "{status} {held}");
        let held_id = Uuid::parse_str(held["id"].as_str().ok_or("reserve response has no intent id")?)?;
        let (status, other) = post_json_as(&app, Some(&controller), &base, serde_json::json!({
            "dedup_key":"pause-free", "task_id":task.id, "profile_id":"coding", "profile_version":1, "deployment_catalog_entity_id":free
        })).await;
        assert!(status.is_success(), "{status} {other}");
        let free_id = Uuid::parse_str(other["id"].as_str().ok_or("reserve response has no intent id")?)?;
        sqlx::query("INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source) VALUES ($1, now() + interval '10 minutes', 'provider_header')")
            .bind(paused).execute(&pool).await?;

        let (status, refused) = post_json_as(&app, Some(&controller), &format!("{base}/{held_id}/lease"), serde_json::json!({"lease_owner": Uuid::new_v4()})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert!(refused.to_string().contains("paused"), "{refused}");
        let (status, _) = post_json_as(&app, Some(&controller), &format!("{base}/{free_id}/lease"), serde_json::json!({"lease_owner": Uuid::new_v4()})).await;
        assert_eq!(status, StatusCode::OK, "an intent on another deployment is not held back");

        sqlx::query("UPDATE model_deployment_pause SET paused_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(paused).execute(&pool).await?;
        let (status, _) = post_json_as(&app, Some(&controller), &format!("{base}/{held_id}/lease"), serde_json::json!({"lease_owner": Uuid::new_v4()})).await;
        assert_eq!(status, StatusCode::OK, "once the pause is over the intent is leased");
        Ok(())
    }

    /// `model-skill-binding` task 2.2 (REQ-MSB-003), through the real REST and the
    /// real registry: the tools a deployment's model is shown are checked on the
    /// server, on create, on edit, and by the import -- not only by a form.
    #[tokio::test]
    async fn a_deployments_skill_tools_are_checked_against_the_registry_on_the_server() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Tools Org", common::OrgSlug::new(format!("tools_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "tools-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "tools-admin").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (status, made) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("p-{s}"), "body": {"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let deployment = |tools: serde_json::Value| serde_json::json!({"provider": format!("p-{s}"), "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "tools": tools}, "capabilities": [], "max_concurrency": 1, "enabled": false});

        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("bad-{s}"), "body": deployment(serde_json::json!(["mcp__semantic_search_requirements"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown tool must be refused on create: {refused}");
        assert!(refused.to_string().contains("mcp__semantic_search_requirements"), "and named: {refused}");
        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("bare-{s}"), "body": deployment(serde_json::json!(["get_requirement"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a name in the wrong form matches nothing and must be refused too: {refused}");

        let good = serde_json::json!(["mcp__semantic_search_specifications", "mcp__get_requirement"]);
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("dep-{s}"), "body": deployment(good)})).await;
        assert_eq!(status, StatusCode::CREATED, "registered tools in the worker's form are accepted: {created}");

        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        let (status, refused) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": deployment(serde_json::json!(["mcp__no_such_tool"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "and the same check guards an edit: {refused}");
        let (_, unchanged) = get_json_as(&app, Some(&admin), &entity_uri).await;
        assert_eq!(unchanged["version"], 1, "a refused edit writes nothing: {unchanged}");
    }

    /// `skill-sets` task 2.1 (REQ-SKS-001), through the real REST and registry: a
    /// set is created and edited by an administrator only, its tools are checked
    /// against the platform's own, and the audit says that it changed without
    /// carrying what the notes say.
    #[tokio::test]
    async fn a_skill_set_is_an_admin_only_versioned_entity_with_registered_tools_and_a_content_free_audit() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Sets Org", common::OrgSlug::new(format!("sets_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "sets-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "sets-dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "sets-admin").await;
        let developer = authenticated_as(&pool, "sets-dev").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let secret_words = format!("PRIVATE-NOTE-{s}");
        let set = |notes: &str, tools: serde_json::Value| serde_json::json!({"display_name": "Requirements first", "notes": notes, "tools": tools});

        let (status, _) = post_json_as(&app, Some(&developer), &uri, serde_json::json!({"kind": "skillset", "slug": format!("set-{s}"), "body": set(&secret_words, serde_json::json!(["mcp__get_requirement"]))})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "only an administrator writes a skill set");

        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": format!("bad-{s}"), "body": set(&secret_words, serde_json::json!(["mcp__no_such_tool"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert!(refused.to_string().contains("mcp__no_such_tool"), "the unknown tool is named: {refused}");

        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": format!("set-{s}"), "body": set(&secret_words, serde_json::json!(["mcp__semantic_search_specifications", "mcp__get_requirement"]))})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!((created["kind"].as_str(), created["version"].as_i64()), (Some("skillset"), Some(1)));
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": set("Edited words.", serde_json::json!(["mcp__get_requirement"]))})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["version"], 2);
        let (status, refused) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 2, "body": set("x", serde_json::json!(["get_requirement"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an edit is held to the registry too: {refused}");

        // The audit records that the set was created and versioned, never what it says.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let actions: Vec<(&str, &str)> = rows.iter().filter(|(p,)| p["kind"] == "skillset").map(|(p,)| (p["action"].as_str().unwrap(), p["slug"].as_str().unwrap())).collect();
        assert!(actions.contains(&("created", format!("set-{s}").as_str())) && actions.iter().any(|(action, _)| *action == "versioned"), "{actions:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains(&secret_words), "the audit must not carry the notes");
    }

    /// `skill-sets` task 2.2 (REQ-SKS-002) through the real REST: the rules for a
    /// deployment's reference to a set are the server's, not a form's.
    #[tokio::test]
    async fn a_deployment_reference_to_a_skill_set_is_checked_on_the_server() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Ref Org", common::OrgSlug::new(format!("ref_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "ref-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "ref-admin").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("p-{s}"), "body": {"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": format!("set-{s}"), "body": {"display_name": "Rules", "notes": "n"}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let deployment = |skills: serde_json::Value| serde_json::json!({"provider": format!("p-{s}"), "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": skills, "capabilities": [], "max_concurrency": 1, "enabled": false});
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("ok-{s}"), "body": deployment(serde_json::json!({"max_chars": 4000, "form": "json-call", "set": format!("set-{s}")}))})).await;
        assert_eq!(status, StatusCode::CREATED, "a deployment may use a set of its organization: {created}");
        for (label, skills) in [
            ("a set together with own notes", serde_json::json!({"max_chars": 4000, "form": "json-call", "set": format!("set-{s}"), "notes": "mine"})),
            ("a set that does not exist", serde_json::json!({"max_chars": 4000, "form": "json-call", "set": "missing"})),
        ] {
            let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("bad-{s}"), "body": deployment(skills)})).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {refused}");
        }
    }

    /// `skill-sets` task 3.1 (REQ-SKS-003), through the real REST and the real feed,
    /// read the way the controller reads it: a deployment that names a set is given
    /// the set's notes and tools, editing the set reaches it without editing the
    /// deployment, and the feed's validator moves.
    #[tokio::test]
    async fn the_feed_gives_a_deployment_its_sets_words_and_an_edit_of_the_set_reaches_it_without_touching_the_deployment() {
        use agent_controller_core::DispatchCatalog;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Feed Sets Org", common::OrgSlug::new(format!("feedsets_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "feed-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "feed-admin").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (set_slug, dep_slug) = (format!("set-{s}"), format!("dep-{s}"));
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("p-{s}"), "body": {"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let set_body = |notes: &str| serde_json::json!({"display_name": "Rules", "notes": notes, "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]});
        let (status, set) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": set_slug, "body": set_body("Old words.")})).await;
        assert_eq!(status, StatusCode::CREATED, "{set}");
        let (status, made) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": dep_slug, "body": {"provider": format!("p-{s}"), "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "set": set_slug}, "capabilities": [], "max_concurrency": 1, "enabled": false}})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");

        let feed = |etag: Option<String>| {
            let (app, admin) = (app.clone(), admin.clone());
            async move {
                let mut request = Request::builder().uri("/agent-catalog").header("authorization", admin);
                if let Some(etag) = etag {
                    request = request.header("if-none-match", etag);
                }
                let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let etag = response.headers().get("etag").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, etag, bytes)
            }
        };
        let (status, etag, bytes) = feed(None).await;
        assert_eq!(status, StatusCode::OK);
        // The feed names a deployment by its catalog identity (the UUID), not by its slug.
        let dep_id = made["id"].as_str().expect("the created deployment has its id").to_owned();
        let read = |bytes: &[u8]| {
            let catalog = DispatchCatalog::from_json(bytes).expect("the controller's own parser must accept the feed");
            catalog.deployments.into_iter().find(|d| d.id == dep_id).expect("the deployment is in the feed")
        };
        let before = read(&bytes);
        let skills = before.skills.as_ref().expect("the deployment has a skills profile");
        assert_eq!(skills.notes.as_deref(), Some("Old words."));
        assert_eq!(skills.tools.as_ref().map(|t| t.len()), Some(2));
        assert_eq!(skills.max_chars, 4000, "the budget stays the deployment's own");

        // Edit only the set.
        let (status, edited) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{}", set["id"].as_str().unwrap()), serde_json::json!({"expected_version": 1, "body": set_body("New words.")})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (status, new_etag, bytes) = feed(etag.clone()).await;
        assert_eq!(status, StatusCode::OK, "a poll with the old validator must fetch again after the set changed");
        assert_ne!(new_etag, etag);
        let after = read(&bytes);
        assert_eq!(after.skills.as_ref().and_then(|s| s.notes.as_deref()), Some("New words."), "the next Job gets the new words");
        assert_eq!(after.version, before.version, "and the deployment was not edited");
    }

    /// plw 4.50 (REQ-PLW-019): a deployment with no `max_output_tokens` and no budget gets no response limit from the
    /// platform in any of the three diagnostic requests (compatibility, propose, coding) -- not the old default of 200 --
    /// and one that sets the limit gets exactly that number, without any budget being enabled.
    #[tokio::test]
    async fn diagnostic_requests_send_no_response_limit_unless_the_deployment_sets_one() {
        use std::sync::Arc;
        let bodies: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let model_app = {
            let bodies = bodies.clone();
            Router::new()
                .route("/v1/models", axum::routing::get(|| async { axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}]})) }))
                .route("/v1/chat/completions", axum::routing::post(move |axum::Json(request): axum::Json<serde_json::Value>| {
                    let bodies = bodies.clone();
                    async move {
                        bodies.lock().unwrap().push(request);
                        let chat = format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": "Sure."}}]}));
                        ([("content-type", "text/event-stream")], chat)
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Limit Org", common::OrgSlug::new(format!("lim_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-l", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-l").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": "lim-provider", "body": {"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let deployment = |limit: Option<u64>| {
            let mut body = serde_json::json!({"provider": "lim-provider", "model_id": "qwen-a", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false});
            if let Some(limit) = limit { body["max_output_tokens"] = serde_json::json!(limit); }
            body
        };
        for (slug, limit) in [("lim-none", None), ("lim-explicit", Some(300))] {
            let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": slug, "body": deployment(limit)})).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
            for endpoint in ["verify", "verify-propose", "verify-coding"] {
                bodies.lock().unwrap().clear();
                let (status, answer) = post_json_as(&app, Some(&admin), &format!("{entity_uri}/{endpoint}"), serde_json::json!({"attempts": 1})).await;
                assert_eq!(status, StatusCode::OK, "{slug} {endpoint}: {answer}");
                let sent = bodies.lock().unwrap().clone();
                assert!(!sent.is_empty(), "{slug} {endpoint}: the check must reach the provider");
                for request in &sent {
                    match limit {
                        None => assert!(request.get("max_tokens").is_none() && request.get("max_completion_tokens").is_none(), "{slug} {endpoint}: the platform added a response limit: {request}"),
                        Some(limit) => assert_eq!(request["max_tokens"], limit, "{slug} {endpoint}: {request}"),
                    }
                }
            }
        }
    }

    /// REQ-PLW-021: a role check the budget refused never reached the model. It is stored as `not_sent`, says so in the answer, and
    /// leaves the standing admission of the same configuration as it was; a changed response limit is another configuration.
    #[tokio::test]
    async fn a_budget_refusal_of_a_role_check_is_not_a_verdict_and_keeps_the_standing_admission() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let chats = Arc::new(AtomicUsize::new(0));
        let model_app = {
            let chats = chats.clone();
            Router::new()
                .route("/v1/models", axum::routing::get(|| async { axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}]})) }))
                .route("/v1/chat/completions", axum::routing::post(move || {
                    let chats = chats.clone();
                    async move {
                        chats.fetch_add(1, Ordering::SeqCst);
                        ([("content-type", "text/event-stream")], format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": "Sure."}}]})))
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Not Sent Org", common::OrgSlug::new(format!("ns_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-n", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-n").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let provider_slug = format!("ns-provider-{}", Uuid::new_v4().simple());
        let provider_slug = provider_slug.as_str();
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": provider_slug, "body": {"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let deployment = |max_output: i64| serde_json::json!({"provider": provider_slug, "model_id": "qwen-a", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false, "token_limit": 5000, "token_window_seconds": 1800, "max_output_tokens": max_output});
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "ns-dep", "body": deployment(60)})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        let entity_uri = format!("/model-catalog/{id}");
        // The window is full: nothing fits, and nothing of the model is asked.
        sqlx::query("INSERT INTO deployment_diagnostic_usage_event (deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, server_recorded_at) VALUES ($1, $2, 'full-window', 'model_verification', 'known', 0, 4990, 0, now())")
            .bind(id).bind(Uuid::new_v4()).execute(&pool).await.unwrap();

        let (status, plain) = post_json_as(&app, Some(&admin), &format!("{entity_uri}/verify"), serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{plain}");
        assert_eq!((plain["request_sent"].as_bool(), plain["not_sent"]["code"].as_str()), (Some(false), Some("token_budget")), "{plain}");
        let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM catalog_verification WHERE entity_id = $1").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(stored, 0, "a request that was not sent is no verification result");

        for role in ["propose", "coding"] {
            let (status, first) = post_json_as(&app, Some(&admin), &format!("{entity_uri}/verify-{role}"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{role}: {first}");
            assert_eq!((first["status"].as_str(), first["request_sent"].as_bool(), first["admitted"].as_bool()), (Some("not_sent"), Some(false), Some(false)), "{role}: {first}");
            assert_eq!(first["problems"][0]["code"], "token_budget", "{role}: {first}");
            let detail = first["problems"][0]["detail"].as_str().unwrap();
            assert!(detail.contains("tokens") && detail.contains("of 5000 left"), "{role}: the reason names the reserve and what is left: {detail}");
            // The configuration was admitted earlier; a refusal of the budget does not take that away.
            sqlx::query("UPDATE catalog_role_admission SET ok = true, required = 3, passed = 3, status = 'admitted' WHERE entity_id = $1 AND role = $2").bind(id).bind(role).execute(&pool).await.unwrap();
            let (_, again) = post_json_as(&app, Some(&admin), &format!("{entity_uri}/verify-{role}"), serde_json::json!({})).await;
            assert_eq!((again["status"].as_str(), again["admitted"].as_bool(), again["passed"].as_i64()), (Some("not_sent"), Some(true), Some(3)), "{role}: the standing admission is kept: {again}");
            let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/{role}-admission")).await;
            assert_eq!((standing["status"].as_str(), standing["admitted"].as_bool(), standing["request_sent"].as_bool()), (Some("not_sent"), Some(true), Some(false)), "{role}: {standing}");
        }
        assert_eq!(chats.load(Ordering::SeqCst), 0, "no model request was sent");

        // Another response limit is another configuration: the old admission is history, not carried over.
        let (status, changed) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": deployment(61)})).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        for role in ["propose", "coding"] {
            let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/{role}-admission")).await;
            assert!(standing.is_null(), "{role}: the new configuration needs its own admission: {standing}");
            let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM catalog_role_admission WHERE entity_id = $1 AND role = $2 AND ok").bind(id).bind(role).fetch_one(&pool).await.unwrap();
            assert_eq!(kept, 1, "{role}: the earlier result stays as history");
        }
    }

    /// plw 4.51 (REQ-PLW-020): a deployment whose one response is larger than its whole token limit (8192/1800/16364) is
    /// refused before a version is written, with both numbers named; an older record of that kind is reported as
    /// incompatible, its check never reaches the model and says the request is too large, and a request that only
    /// finds the window busy keeps the ordinary denial. Nothing of the usage ledger is touched.
    #[tokio::test]
    async fn a_response_larger_than_the_whole_budget_is_refused_before_saving_and_an_old_record_is_diagnosed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let chats = Arc::new(AtomicUsize::new(0));
        let model_app = {
            let chats = chats.clone();
            Router::new()
                .route("/v1/models", axum::routing::get(|| async { axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}]})) }))
                .route("/v1/chat/completions", axum::routing::post(move || {
                    let chats = chats.clone();
                    async move {
                        chats.fetch_add(1, Ordering::SeqCst);
                        ([("content-type", "text/event-stream")], format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": "Sure."}}]})))
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Budget Fit Org", common::OrgSlug::new(format!("fit_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-f", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-f").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let provider_slug = format!("fit-provider-{}", Uuid::new_v4().simple());
        let provider_slug = provider_slug.as_str();
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": provider_slug, "body": {"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let deployment = |limit: i64, max_output: i64| serde_json::json!({"provider": provider_slug, "model_id": "qwen-a", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false, "token_limit": limit, "token_window_seconds": 1800, "max_output_tokens": max_output});
        let deployments_in_catalog = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM catalog_entity WHERE org_id = $1 AND kind = 'deployment'").bind(org.as_uuid()).fetch_one(&pool).await.unwrap() };

        // 8192 / 1800 / 16364: refused before anything is written, both numbers named, no model call.
        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "fit-bad", "body": deployment(8192, 16364)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let text = refused.as_str().map_or_else(|| refused.to_string(), str::to_owned);
        assert!(text.contains("16364") && text.contains("8192"), "the refusal names both numbers: {text}");
        assert_eq!(deployments_in_catalog().await, 0, "no version is written");
        assert_eq!(chats.load(Ordering::SeqCst), 0);

        // A response as large as the whole limit is not larger than it; a new version that raises it past the limit is refused.
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "fit-ok", "body": deployment(8192, 4096)})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        let entity_uri = format!("/model-catalog/{id}");
        let (status, refused) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": deployment(8192, 16364)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let (_, standing) = get_json_as(&app, Some(&admin), &entity_uri).await;
        assert_eq!(standing["version"], 1, "the refused edit wrote nothing");

        // An older record of that kind (written before the check): reported, never dispatched, checked without a model call.
        sqlx::query("UPDATE catalog_entity_version SET body = body || '{\"max_output_tokens\": 16364}'::jsonb WHERE entity_id = $1 AND version = 1").bind(id).execute(&pool).await.unwrap();
        let events_before: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1) + (SELECT count(*) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1)").bind(id).fetch_one(&pool).await.unwrap();
        let (status, budget) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/budget")).await;
        assert_eq!(status, StatusCode::OK, "{budget}");
        assert_eq!((budget["status"].as_str(), budget["max_output_tokens"].as_i64(), budget["token_limit"].as_i64()), (Some("incompatible"), Some(16364), Some(8192)), "{budget}");
        let (status, checked) = post_json_as(&app, Some(&admin), &format!("{entity_uri}/verify"), serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{checked}");
        let denial = checked["checks"].as_array().unwrap().iter().find(|check| check["name"] == "request_too_large").unwrap_or_else(|| panic!("{checked}"));
        assert_eq!(denial["ok"], false);
        assert!(denial["detail"].as_str().unwrap().contains("8192"), "the refusal names the limit: {denial}");
        assert_eq!(chats.load(Ordering::SeqCst), 0, "an impossible request never reaches the provider");
        let events_after: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1) + (SELECT count(*) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1)").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(events_before, events_after, "the diagnosis keeps the usage ledger as it was");

        // A request that fits an empty window but finds it busy keeps the ordinary denial, not "too large".
        let (status, busy) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "fit-busy", "body": deployment(5000, 60)})).await;
        assert_eq!(status, StatusCode::CREATED, "{busy}");
        let busy_id = Uuid::parse_str(busy["id"].as_str().unwrap()).unwrap();
        sqlx::query("INSERT INTO deployment_diagnostic_usage_event (deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, server_recorded_at) VALUES ($1, $2, 'busy-window', 'model_verification', 'known', 0, 4990, 0, now())")
            .bind(busy_id).bind(Uuid::new_v4()).execute(&pool).await.unwrap();
        let (_, checked) = post_json_as(&app, Some(&admin), &format!("/model-catalog/{busy_id}/verify"), serde_json::json!({})).await;
        let denial = checked["checks"].as_array().unwrap().iter().find(|check| check["name"] == "token_budget").unwrap_or_else(|| panic!("{checked}"));
        assert_eq!(denial["ok"], false);
        assert!(!checked["checks"].as_array().unwrap().iter().any(|check| check["name"] == "request_too_large"), "a busy window is not an impossible request: {denial}");
        let detail = denial["detail"].as_str().unwrap();
        assert!(detail.contains("of 5000 left"), "a busy window names the reserve and what is left: {detail}");
        assert_eq!(chats.load(Ordering::SeqCst), 0);
    }
