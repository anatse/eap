use super::*;

    /// model-catalog-cleanup (REQ-MCC-002/003): an entity is deleted softly (a new version, the history stays, the default list leaves it
    /// out, `include_deleted` shows it), what still refers to it -- or a run under way on it -- refuses the deletion with 409 naming the
    /// referrers, a new reference to a deleted entity is refused, an assignment is deleted without conditions, and only a person with
    /// `Admin` may delete. The graph is provider <- deployment <- runtime -> profile <- assignment.
    #[tokio::test]
    async fn a_catalog_entity_is_deleted_softly_and_what_refers_to_it_refuses_the_deletion() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Catalog Delete", common::OrgSlug::new(format!("catalog_del_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-d", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-d", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-d").await;
        let developer = authenticated_as(&pool, "dev-d").await;
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string();
        let slug = |what: &str| format!("{what}-{s}");
        let make = |kind: &'static str, slug: String, body: serde_json::Value| {
            let (app, admin, uri) = (app.clone(), admin.clone(), uri.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body})).await;
                assert_eq!(status, StatusCode::CREATED, "{kind}: {created}");
                created["id"].as_str().unwrap().to_owned()
            }
        };
        let delete = |who: &str, id: &str| {
            let (app, who, id) = (app.clone(), who.to_owned(), id.to_owned());
            async move { delete_as(&app, Some(&who), &format!("/model-catalog/{id}")).await }
        };
        let listed = |kind: &'static str, deleted: bool| {
            let (app, admin, uri) = (app.clone(), admin.clone(), uri.clone());
            async move {
                let (_, list) = get_json_as(&app, Some(&admin), &format!("{uri}?kind={kind}{}", if deleted { "&include_deleted=true" } else { "" })).await;
                list.as_array().unwrap().iter().map(|e| e["slug"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
            }
        };

        let provider = make("provider", slug("prov"), serde_json::json!({"display_name": "P", "kind": "openai-compatible", "base_url": "http://p/v1", "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true})).await;
        let deployment = make("deployment", slug("dep"), serde_json::json!({"provider": slug("prov"), "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false})).await;
        let profile = make("profile", slug("prof"), serde_json::json!({"display_name": "w", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})).await;
        let runtime = make("runtime", slug("run"), serde_json::json!({"profile_id": slug("prof"), "profile_version": 1, "role": "coding", "deployment": slug("dep"), "priority": 1, "max_concurrency": 1, "enabled": false})).await;
        let assignment = make("assignment", slug("assign"), serde_json::json!({"profile_id": slug("prof"), "profile_version": 1, "scope": {"kind": "organization", "id": org.as_uuid().to_string()}, "effect": "allow", "enabled": false})).await;

        // Everything below the top refuses, and the refusal names who refers to it; nothing changes.
        for (what, id, referrer) in [("the provider", &provider, "deployment"), ("the deployment", &deployment, "runtime"), ("the profile", &profile, "runtime")] {
            let (status, body) = delete(&admin, id).await;
            assert_eq!(status, StatusCode::CONFLICT, "{what} is referred to: {body}");
            assert!(body.to_string().contains(referrer), "{what}: the refusal names its referrer: {body}");
        }
        assert_eq!(get_json_as(&app, Some(&admin), &format!("/model-catalog/{provider}")).await.1["version"], 1, "a refused deletion changes nothing");

        // Only a person with Admin deletes.
        assert_eq!(delete(&developer, &assignment).await.0, StatusCode::FORBIDDEN);

        // An assignment goes without conditions; the profile still has its runtime. The runtime goes, then the profile.
        assert_eq!(delete(&admin, &assignment).await.0, StatusCode::OK);
        assert_eq!(delete(&admin, &profile).await.0, StatusCode::CONFLICT, "the runtime still names the profile");
        let (status, deleted) = delete(&admin, &runtime).await;
        assert_eq!((status, deleted["body"]["deleted"].as_bool(), deleted["version"].as_i64()), (StatusCode::OK, Some(true), Some(2)), "{deleted}");
        assert_eq!(delete(&admin, &profile).await.0, StatusCode::OK);
        assert_eq!(delete(&admin, &deployment).await.0, StatusCode::OK);
        assert_eq!(delete(&admin, &provider).await.0, StatusCode::OK);

        // Deleted entities leave the default list, show on request and keep their history.
        assert!(!listed("runtime", false).await.contains(&slug("run")), "the default list leaves the deleted out");
        assert!(listed("runtime", true).await.contains(&slug("run")), "include_deleted shows it");
        let (_, history) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{runtime}/history")).await;
        assert_eq!(history.as_array().unwrap().len(), 2, "the version before the deletion stays: {history}");
        assert_eq!(delete(&admin, &runtime).await.0, StatusCode::CONFLICT, "a deleted entity is not deleted again");

        // A run under way on a profile or deployment refuses their deletion, though nothing in the catalog refers to them.
        let busy_provider = make("provider", slug("prov2"), serde_json::json!({"display_name": "P", "kind": "openai-compatible", "base_url": "http://p/v1", "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true})).await;
        let busy_deployment = make("deployment", slug("dep2"), serde_json::json!({"provider": slug("prov2"), "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false})).await;
        let busy_profile = make("profile", slug("prof2"), serde_json::json!({"display_name": "w", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})).await;
        let repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id).bind(format!("catalog-delete-{repo_id}")).bind(format!("/tmp/catalog-delete-{repo_id}")).execute(&pool).await.unwrap();
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status, profile_id, profile_version, deployment_catalog_entity_id) VALUES ($1, $2, 'alice', 'agent', 'test', 'running', $3, 1, $4)")
            .bind(run_id).bind(repo_id).bind(slug("prof2")).bind(busy_deployment.parse::<Uuid>().unwrap()).execute(&pool).await.unwrap();
        for (what, id) in [("the profile", &busy_profile), ("the deployment", &busy_deployment)] {
            let (status, body) = delete(&admin, id).await;
            assert_eq!(status, StatusCode::CONFLICT, "{what} has a run under way: {body}");
            assert!(body.to_string().contains("run"), "{what}: the refusal says a run is under way: {body}");
        }
        // A run made an hour ago and not started yet is still under way; one made a day ago and never started is abandoned and is not.
        sqlx::query("UPDATE agent_run SET status = 'created', created_at = now() - interval '1 hour' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        for id in [&busy_profile, &busy_deployment] {
            assert_eq!(delete(&admin, id).await.0, StatusCode::CONFLICT, "a fresh created run is under way");
        }
        sqlx::query("UPDATE agent_run SET created_at = now() - interval '25 hours' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        for id in [&busy_profile, &busy_deployment, &busy_provider] {
            assert_eq!(delete(&admin, id).await.0, StatusCode::OK, "free once the run is abandoned");
        }

        // A new reference to a deleted entity is refused.
        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "runtime", "slug": slug("run2"), "body": {"profile_id": slug("prof"), "profile_version": 1, "role": "coding", "deployment": slug("dep"), "priority": 1, "max_concurrency": 1, "enabled": false}})).await;
        assert_eq!(status, StatusCode::CONFLICT, "a runtime on a deleted deployment: {refused}");
    }

    /// agent-images-and-run-journal 1.1 (REQ-ARI-001, REQ-ARI-005): a member reads the organization's images and its stack tag
    /// dictionary, only an administrator registers an image or edits the dictionary, and an image with a stack tag outside the
    /// dictionary is refused with the tag named.
    #[tokio::test]
    async fn any_member_reads_agent_images_and_only_an_administrator_writes_them() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Agent Images", common::OrgSlug::new(format!("agent_img_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-i", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-i", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-i").await;
        let developer = authenticated_as(&pool, "dev-i").await;
        let stranger = authenticated_as(&pool, "stranger-i").await;
        let app = build_app(state);
        let catalog = format!("/orgs/{}/model-catalog", org.as_uuid());
        let images = format!("/orgs/{}/agent-images", org.as_uuid());
        let dictionary = format!("/orgs/{}/stack-tags", org.as_uuid());
        // A real registry holds the image: registering one asks it (REQ-ARI-002).
        let registry = crate::oci_registry::test_registry::TestRegistry::start(false).await;
        let digest = registry.push_image("agents/rust", None, "rust-1.98", false).await;
        let (status, made) = post_json_as(&app, Some(&admin), &catalog, serde_json::json!({"kind": "registry", "slug": format!("reg-{}", Uuid::new_v4().simple()), "body": {"display_name": "Test registry", "url": registry.url(), "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let registry_slug = made["slug"].as_str().unwrap().to_owned();
        let image = |stack: &str| serde_json::json!({"kind": "image", "slug": "rust-198", "body": {"display_name": "Rust 1.98", "registry": registry_slug, "reference": format!("{}/agents/rust@{digest}", registry.host()), "stack_tags": [stack], "tags": ["cargo-cache"], "roles": ["coding"]}});

        // Only an administrator registers an image or edits the dictionary.
        assert_eq!(post_json_as(&app, Some(&developer), &catalog, image("rust")).await.0, StatusCode::FORBIDDEN);
        assert_eq!(put_json_as(&app, Some(&developer), &dictionary, serde_json::json!({"tags": ["rust", "zig"]})).await.0, StatusCode::FORBIDDEN);

        // A stack tag outside the dictionary is refused, naming the tag.
        let (status, refused) = post_json_as(&app, Some(&admin), &catalog, image("rustt")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert!(refused.to_string().contains("rustt"), "{refused}");
        let (status, created) = post_json_as(&app, Some(&admin), &catalog, image("rust")).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        // Any member reads both; a stranger to the organization reads neither.
        let (status, listed) = get_json_as(&app, Some(&developer), &images).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed.as_array().unwrap().iter().map(|e| e["slug"].as_str().unwrap()).collect::<Vec<_>>(), vec!["rust-198"]);
        let (status, tags) = get_json_as(&app, Some(&developer), &dictionary).await;
        assert_eq!(status, StatusCode::OK, "{tags}");
        assert!(tags["tags"].as_array().unwrap().iter().any(|t| t == "rust"), "{tags}");
        assert_eq!(get_json_as(&app, Some(&stranger), &images).await.0, StatusCode::FORBIDDEN);
        assert_eq!(get_json_as(&app, Some(&stranger), &dictionary).await.0, StatusCode::FORBIDDEN);

        // The administrator edits the dictionary; the new tag is then accepted and a bad one is refused.
        let (status, _) = put_json_as(&app, Some(&admin), &dictionary, serde_json::json!({"tags": ["rust", "rustt"]})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(put_json_as(&app, Some(&admin), &dictionary, serde_json::json!({"tags": ["Not A Tag"]})).await.0, StatusCode::BAD_REQUEST);
        let (status, again) = post_json_as(&app, Some(&admin), &catalog, serde_json::json!({"kind": "image", "slug": "rust-typo", "body": image("rustt")["body"]})).await;
        assert_eq!(status, StatusCode::CREATED, "{again}");
    }

    /// agent-images-and-run-journal 1.2 (REQ-ARI-002, REQ-ARI-006): images are registered from several registries of an organization,
    /// one of them behind a password, and each is checked against the registry that holds it -- two REAL `distribution` containers,
    /// not a stub that answers 200 to every path. An unknown digest, wrong or missing credentials, a registry that is not the
    /// organization's or is switched off, and a host that is not the registry's are all refused with a reason; the registry under an
    /// image is not deleted; "Check" asks the registry again.
    #[tokio::test]
    async fn images_are_verified_against_the_registries_of_their_organization() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Registries", common::OrgSlug::new(format!("registries_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-r", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-r").await;
        let app = build_app(state);
        let catalog = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string();
        let secrets = |name: &str| format!("/orgs/{}/model-catalog-secrets/{name}", org.as_uuid());

        let open = crate::oci_registry::test_registry::TestRegistry::start(false).await;
        let locked = crate::oci_registry::test_registry::TestRegistry::start(true).await;
        let open_digest = open.push_image("agents/rust", None, "rust-open", false).await;
        let locked_digest = locked.push_image("agents/node", None, "node-locked", true).await;

        // Credentials live in platform secrets as user:password; one secret is right, one is wrong.
        for (name, value) in [(format!("pull-{s}"), format!("{}:{}", crate::oci_registry::test_registry::USER, crate::oci_registry::test_registry::PASSWORD)), (format!("badpull-{s}"), format!("{}:wrong", crate::oci_registry::test_registry::USER))] {
            assert_eq!(put_json_as(&app, Some(&admin), &secrets(&name), serde_json::json!({"value": value})).await.0, StatusCode::OK);
        }
        let registry = |name: &str, url: String, secret: Option<String>, enabled: bool| {
            let mut body = serde_json::json!({"display_name": name, "url": url, "enabled": enabled});
            if let Some(secret) = secret {
                body["secret_ref"] = serde_json::json!({"store": "platform", "name": secret, "version": 1});
            }
            serde_json::json!({"kind": "registry", "slug": format!("{name}-{s}"), "body": body})
        };
        let slug = |name: &str| format!("{name}-{s}");
        for (name, url, secret, enabled) in [
            ("open", open.url(), None, true),
            ("locked", locked.url(), Some(format!("pull-{s}")), true),
            ("lockedbad", locked.url(), Some(format!("badpull-{s}")), true),
            ("lockednone", locked.url(), None, true),
            ("off", open.url(), None, false),
        ] {
            let (status, made) = post_json_as(&app, Some(&admin), &catalog, registry(name, url, secret, enabled)).await;
            assert_eq!(status, StatusCode::CREATED, "{name}: {made}");
        }
        let image = |slug: &str, registry: &str, host: &str, repository: &str, digest: &str| serde_json::json!({"kind": "image", "slug": format!("{slug}-{s}"), "body": {
            "display_name": slug, "registry": format!("{registry}-{s}"), "reference": format!("{host}/{repository}@{digest}"), "stack_tags": ["rust"], "roles": ["coding"],
            "verified_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000"}});
        let refused = |status: StatusCode, body: &serde_json::Value, needle: &str| {
            assert!(status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST, "{status}: {body}");
            assert!(body.to_string().contains(needle), "the reason says {needle:?}: {body}");
        };

        // Both registries hold an image of the organization, each with the digest the registry itself confirmed -- not what was typed.
        let (status, from_open) = post_json_as(&app, Some(&admin), &catalog, image("rust", "open", &open.host(), "agents/rust", &open_digest)).await;
        assert_eq!(status, StatusCode::CREATED, "{from_open}");
        assert_eq!(from_open["body"]["verified_digest"], open_digest.as_str(), "the server writes verified_digest, a typed one is overwritten");
        assert!(from_open["body"]["verified_at"].is_string(), "{from_open}");
        let (status, from_locked) = post_json_as(&app, Some(&admin), &catalog, image("node", "locked", &locked.host(), "agents/node", &locked_digest)).await;
        assert_eq!(status, StatusCode::CREATED, "an image behind a password: {from_locked}");
        assert_eq!(from_locked["body"]["verified_digest"], locked_digest.as_str());

        // A digest the registry does not hold -- the case a stub that answers 200 to everything would let through.
        let unknown = format!("sha256:{}", "ab".repeat(32));
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("typo", "open", &open.host(), "agents/rust", &unknown)).await;
        refused(status, &body, "not in the registry");
        // Right digest, wrong repository: the registry knows the manifest elsewhere, not here.
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("wrongrepo", "open", &open.host(), "agents/other", &open_digest)).await;
        refused(status, &body, "not in the registry");
        // Wrong credentials, and none at all.
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("badpw", "lockedbad", &locked.host(), "agents/node", &locked_digest)).await;
        refused(status, &body, "rejected the credentials");
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("nopw", "lockednone", &locked.host(), "agents/node", &locked_digest)).await;
        refused(status, &body, "needs credentials");
        // A registry the organization has not set up, one that is switched off, and a host that is not the registry's.
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("nope", "nosuch", &open.host(), "agents/rust", &open_digest)).await;
        refused(status, &body, "nosuch");
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("offimg", "off", &open.host(), "agents/rust", &open_digest)).await;
        refused(status, &body, "disabled");
        let (status, body) = post_json_as(&app, Some(&admin), &catalog, image("otherhost", "open", "ghcr.io", "agents/rust", &open_digest)).await;
        refused(status, &body, "ghcr.io");

        // The registry under an image stays.
        let (status, listed) = get_json_as(&app, Some(&admin), &format!("{catalog}?kind=registry")).await;
        assert_eq!(status, StatusCode::OK);
        let open_id = listed.as_array().unwrap().iter().find(|e| e["slug"] == slug("open").as_str()).unwrap()["id"].as_str().unwrap().to_owned();
        let (status, body) = delete_as(&app, Some(&admin), &format!("/model-catalog/{open_id}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.to_string().contains(&format!("image rust-{s}")), "the refusal names the image: {body}");

        // "Check" asks again: it records a new version while the manifest is there, and says why when it is not.
        let image_id = from_open["id"].as_str().unwrap();
        let (status, rechecked) = post_json_as(&app, Some(&admin), &format!("/model-catalog/{image_id}/verify-image"), serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{rechecked}");
        assert_eq!(rechecked["version"], 2);
        open.delete_manifest("agents/rust", &open_digest, false).await;
        let (status, body) = post_json_as(&app, Some(&admin), &format!("/model-catalog/{image_id}/verify-image"), serde_json::json!({})).await;
        refused(status, &body, "not in the registry");
        assert_eq!(get_json_as(&app, Some(&admin), &format!("/model-catalog/{image_id}")).await.1["version"], 2, "a failed check changes nothing");
    }

    /// agent-images-and-run-journal 2.2 (REQ-ARJ-002, REQ-ARJ-003, REQ-ARJ-006): the server takes one journal entry of the run at a
    /// time. It masks the run's own secrets BY VALUE -- the grant, the key of its model, the key of the advisor its profile names, the
    /// credentials of the registry its image lives in, none of which has a recognisable shape -- as well as token shapes; it cuts what is
    /// over 1 MiB and says the original size; the body is in the real object store (MinIO) and only the index in Postgres; the same entry
    /// again records nothing; and a run that is not the caller's, is over, or has no journal takes nothing.
    #[tokio::test]
    async fn the_server_takes_journal_entries_masked_bounded_and_once() {
        use futures::StreamExt;
        let fixture = proposal_fixture(false).await;
        let (pool, state) = (fixture.pool.clone(), fixture.state.clone());
        let repo = fixture.repo_id.as_uuid();
        let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo).fetch_one(&pool).await.unwrap();
        let s = Uuid::new_v4().simple().to_string();
        let off_run = fixture.run_id;

        // The organization turns the journal on; the run made after that writes one, the one made before does not.
        state.organizations.set_journal_settings(common::OrgId::new(org_id), metadata::AgentRunJournalSettings { enabled: true, retention_days: 30 }).await.unwrap();
        let session = mcp_initialize(&fixture.app).await;
        let created = mcp_call_tool(&fixture.app, &session, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "journal-test"})).await;
        let run = created["result"]["structuredContent"].clone();
        let run_id: Uuid = run["id"].as_str().unwrap().parse().unwrap();
        let grant_token = run["grant_token"].as_str().unwrap().to_owned();
        let grant = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{grant_token}")));
        let uri = |run: Uuid, seq: i32| format!("/repos/{repo}/agent-runs/{run}/journal/{seq}");

        // The secrets this run is known to hold, each in the shape a real key has: nothing a pattern could recognise.
        let model_key = format!("plain-model-key-{s}");
        let advisor_key = format!("plain-advisor-key-{s}");
        let registry_password = format!("registry-pass-{s}");
        let put_secret = |name: String, value: String| {
            let (state, pool) = (state.clone(), pool.clone());
            async move {
                let id = state.secret_store.put_secret(value.as_bytes()).await.unwrap();
                sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'test', 'test')")
                    .bind(org_id).bind(name).bind(id.as_uuid()).execute(&pool).await.unwrap();
            }
        };
        put_secret(format!("model-key-{s}"), model_key.clone()).await;
        put_secret(format!("advisor-key-{s}"), advisor_key.clone()).await;
        put_secret(format!("registry-cred-{s}"), format!("puller:{registry_password}")).await;
        let catalog = |kind: metadata::CatalogKind, slug: String, body: serde_json::Value| {
            let state = state.clone();
            async move { state.model_catalog.create(org_id, kind, &slug, &body, "test").await.unwrap(); }
        };
        let secret_ref = |name: String| serde_json::json!({"store": "platform", "name": name, "version": 1});
        catalog(metadata::CatalogKind::Provider, format!("adv-prov-{s}"), serde_json::json!({"display_name": "Advisor", "kind": "openai-compatible", "base_url": "http://adv/v1", "secret_ref": secret_ref(format!("advisor-key-{s}")), "external": false, "enabled": true})).await;
        catalog(metadata::CatalogKind::Deployment, format!("adv-dep-{s}"), serde_json::json!({"provider": format!("adv-prov-{s}"), "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false})).await;
        catalog(metadata::CatalogKind::Registry, format!("reg-{s}"), serde_json::json!({"display_name": "R", "url": "http://127.0.0.1:9", "secret_ref": secret_ref(format!("registry-cred-{s}")), "enabled": true})).await;
        catalog(metadata::CatalogKind::Image, format!("img-{s}"), serde_json::json!({"display_name": "I", "registry": format!("reg-{s}"), "reference": format!("127.0.0.1:9/agents/rust@sha256:{}", "ab".repeat(32)), "roles": ["coding"]})).await;
        catalog(metadata::CatalogKind::Profile, format!("prof-{s}"), serde_json::json!({"display_name": "P", "purpose": "p", "ready": false, "capabilities": [], "isolation": "standard", "image": format!("img-{s}"), "image": format!("img-{s}"), "advisor_deployment": format!("adv-dep-{s}"), "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})).await;
        sqlx::query("UPDATE agent_run SET deployment_id = 'run-dep', deployment_version = 1, model_secret_store = 'platform', model_secret_name = $2, model_secret_version = 1, profile_id = $3, profile_version = 1 WHERE id = $1")
            .bind(run_id).bind(format!("model-key-{s}")).bind(format!("prof-{s}")).execute(&pool).await.unwrap();

        let read_blob = |key: String| {
            let state = state.clone();
            async move {
                let mut stream = state.blob_store.get_stream(&key).await.unwrap();
                let mut bytes = Vec::new();
                while let Some(chunk) = stream.next().await {
                    bytes.extend_from_slice(&chunk.unwrap());
                }
                String::from_utf8(bytes).unwrap()
            }
        };
        let row = |run: Uuid, seq: i32| {
            let pool = pool.clone();
            async move { sqlx::query_as::<_, (String, Option<i32>, i32, i32, bool, String)>("SELECT kind, round, size_bytes, original_size_bytes, truncated, blob_key FROM agent_run_journal_entry WHERE run_id = $1 AND seq = $2").bind(run).bind(seq).fetch_optional(&pool).await.unwrap() }
        };

        // 1. The run's secrets are replaced by value, wherever in the entry they stand, and token shapes with them.
        let leaky = serde_json::json!({
            "tool": "shell", "arguments": {"cmd": format!("curl -H 'Authorization: Bearer {grant_token}' --key {model_key}")},
            "result": [format!("advisor said {advisor_key}"), {"pull": format!("puller:{registry_password}"), "again": registry_password.clone()}],
            "env": "OPENAI=sk-or-v1-0123456789abcdef0123456789 AWS=AKIAABCDEFGHIJKLMNOP",
            "pem": "-----BEGIN RSA PRIVATE KEY-----\nMIIEabc\n-----END RSA PRIVATE KEY-----"
        });
        let (status, taken) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 1), serde_json::json!({"kind": "tool_call", "round": 3, "body": leaky})).await;
        assert_eq!((status, &taken["recorded"]), (StatusCode::OK, &serde_json::json!(true)), "{taken}");
        let (kind, round, size, original, truncated, key) = row(run_id, 1).await.expect("the index row");
        assert_eq!((kind.as_str(), round, truncated), ("tool_call", Some(3), false));
        assert_eq!(size, original);
        assert_eq!(key, format!("agent-run-journal/{org_id}/{run_id}/1.json"));
        let stored = read_blob(key.clone()).await;
        assert_eq!(stored.len() as i32, size, "the object in the store is the one the index describes");
        for secret in [grant_token.as_str(), &model_key, &advisor_key, &registry_password, "sk-or-v1", "AKIAABCDEFGHIJKLMNOP", "MIIEabc"] {
            assert!(!stored.contains(secret), "{secret} reached the store: {stored}");
        }
        assert!(stored.contains("shell") && stored.contains("***"), "what is not secret is kept: {stored}");

        // 2. The same entry again records nothing; another body for the same seq is a conflict; the original stays.
        let (status, again) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 1), serde_json::json!({"kind": "tool_call", "round": 3, "body": leaky})).await;
        assert_eq!((status, &again["recorded"]), (StatusCode::OK, &serde_json::json!(false)), "{again}");
        let (status, _) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 1), serde_json::json!({"kind": "note", "body": {"other": true}})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let held: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_journal_entry WHERE run_id = $1").bind(run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(held, 1, "a retry is not a second entry");
        assert_eq!(read_blob(key).await, stored);

        // 3. An entry over the limit is cut, marked, and keeps the size it had.
        let (status, big) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 2), serde_json::json!({"kind": "model_response", "round": 3, "body": {"text": "x".repeat(2 * 1024 * 1024)}})).await;
        assert_eq!((status, &big["truncated"]), (StatusCode::OK, &serde_json::json!(true)), "{big}");
        let (_, _, size, original, truncated, key) = row(run_id, 2).await.unwrap();
        assert!(truncated && size as usize <= agent_run_journal::MAX_ENTRY_BYTES && original as usize > 2 * 1024 * 1024, "{size} {original}");
        let cut: serde_json::Value = serde_json::from_str(&read_blob(key).await).unwrap();
        assert_eq!((cut["truncated"].clone(), cut["original_size_bytes"].as_i64()), (serde_json::json!(true), Some(i64::from(original))));

        // 4. Not the run's own, not a kind there is, and a run whose journal was off when it was made.
        let stranger = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", auth::pat::create_agent(&pool, "somebody-else", "stranger", None).await.unwrap().token)));
        let (status, _) = put_json_as(&app_of(&fixture), Some(&stranger), &uri(run_id, 3), serde_json::json!({"kind": "note", "body": {}})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 3), serde_json::json!({"kind": "stdout", "body": {}})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let off_grant = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", fixture.grant.trim_start_matches("Bearer "))));
        let (status, off) = put_json_as(&app_of(&fixture), Some(&off_grant), &uri(off_run, 1), serde_json::json!({"kind": "note", "body": {}})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{off}");
        assert!(row(off_run, 1).await.is_none());

        // 5. A store that does not answer takes the entry back as a 503: nothing half-written, nothing unmasked, and the retry works.
        let mut broken = state.clone();
        broken.blob_store = std::sync::Arc::new(storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::S3(storage::S3Config {
            bucket: "nowhere".into(), endpoint: "http://127.0.0.1:1".into(), region: "us-east-1".into(), access_key_id: "x".into(), secret_access_key: "y".into(),
        })).unwrap());
        let (status, _) = put_json_as(&build_app(broken), Some(&grant), &uri(run_id, 4), serde_json::json!({"kind": "note", "body": {"n": 1}})).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(row(run_id, 4).await.is_none(), "no index row for a body that was not stored");
        let (status, retried) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 4), serde_json::json!({"kind": "note", "body": {"n": 1}})).await;
        assert_eq!((status, &retried["recorded"]), (StatusCode::OK, &serde_json::json!(true)));

        // 6a. A gap the worker reports marks the run incomplete from the smallest entry it could not record, and shows on the run.
        let state_uri = format!("/repos/{repo}/agent-runs/{run_id}/journal-state");
        for (reported, expected) in [(9, 9), (5, 5), (7, 5)] {
            let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &state_uri, serde_json::json!({"first_missing_seq": reported})).await;
            assert_eq!((status, body["journal_first_missing_seq"].as_i64()), (StatusCode::OK, Some(expected)), "{body}");
        }
        let (status, shown) = get_json_as(&app_of(&fixture), Some(&grant), &format!("/repos/{repo}/agent-runs/{run_id}")).await;
        assert_eq!((status, shown["journal_incomplete"].clone(), shown["journal_first_missing_seq"].as_i64()), (StatusCode::OK, serde_json::json!(true), Some(5)), "{shown}");
        let (status, _) = put_json_as(&app_of(&fixture), Some(&stranger), &state_uri, serde_json::json!({"first_missing_seq": 1})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = put_json_as(&app_of(&fixture), Some(&grant), &state_uri, serde_json::json!({"first_missing_seq": 0})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 6. A run that is over writes no more.
        sqlx::query("UPDATE agent_run SET status = 'completed', finished_at = now() WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        let (status, _) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 5), serde_json::json!({"kind": "note", "body": {}})).await;
        assert_eq!(status, StatusCode::CONFLICT);

        // 7. The tail of a run that ended under its worker: the worker announces the last `seq` it issued, and entries up to it are taken
        // after the end -- nothing above, nothing from anyone else, and the announcement is made once.
        let (status, body) = put_json_as(&app_of(&fixture), Some(&stranger), &state_uri, serde_json::json!({"cursor": 7})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &state_uri, serde_json::json!({"cursor": 0})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &state_uri, serde_json::json!({"cursor": 7})).await;
        assert_eq!((status, body["journal_cursor"].as_i64()), (StatusCode::OK, Some(7)), "{body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &state_uri, serde_json::json!({"cursor": 9000})).await;
        assert_eq!((status, body["journal_cursor"].as_i64()), (StatusCode::OK, Some(7)), "the first announcement stands: {body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 5), serde_json::json!({"kind": "note", "body": {"tail": 5}})).await;
        assert_eq!((status, &body["recorded"]), (StatusCode::OK, &serde_json::json!(true)), "an entry up to the cursor is taken after the end: {body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 7), serde_json::json!({"kind": "note", "body": {"tail": 7}})).await;
        assert_eq!((status, &body["recorded"]), (StatusCode::OK, &serde_json::json!(true)), "the cursor itself is taken: {body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 8), serde_json::json!({"kind": "note", "body": {"tail": 8}})).await;
        assert_eq!(status, StatusCode::CONFLICT, "an entry above the cursor is refused: {body}");
        assert!(row(run_id, 8).await.is_none());
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 5), serde_json::json!({"kind": "note", "body": {"tail": "other"}})).await;
        assert_eq!(status, StatusCode::CONFLICT, "an entry that is there stays as it was: {body}");
        let (status, body) = put_json_as(&app_of(&fixture), Some(&grant), &uri(run_id, 5), serde_json::json!({"kind": "note", "body": {"tail": 5}})).await;
        assert_eq!((status, &body["recorded"]), (StatusCode::OK, &serde_json::json!(false)), "the same entry again records nothing: {body}");
    }

    /// agent-images-and-run-journal 2.4 (REQ-ARJ-005): the journal is read page by page, by REST and by the MCP tool, with the rights to read the
    /// run -- the same answer for each caller as reading the run itself gives in the same channel, so neither channel is the soft one. A page
    /// ends where `next_after_seq` says and no entry is lost or repeated between pages; an object that changed in the store is not shown as
    /// the entry.
    #[tokio::test]
    async fn the_journal_is_read_page_by_page_with_the_rights_of_reading_the_run_in_both_channels() {
        let fixture = proposal_fixture(false).await;
        let (pool, state) = (fixture.pool.clone(), fixture.state.clone());
        let repo = fixture.repo_id.as_uuid();
        let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo).fetch_one(&pool).await.unwrap();
        let off_run = fixture.run_id;
        state.organizations.set_journal_settings(common::OrgId::new(org_id), metadata::AgentRunJournalSettings { enabled: true, retention_days: 30 }).await.unwrap();
        let session = mcp_initialize(&fixture.app).await;
        let created = mcp_call_tool(&fixture.app, &session, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "journal-read-test"})).await;
        let run = created["result"]["structuredContent"].clone();
        let run_id: Uuid = run["id"].as_str().unwrap().parse().unwrap();
        let grant_token = run["grant_token"].as_str().unwrap().to_owned();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let grant = basic(&grant_token);

        // Five entries, the third one over the limit; one of them carries a recognisable marker.
        for seq in 1..=5 {
            let body = if seq == 3 { serde_json::json!({"text": "y".repeat(1_500_000)}) } else { serde_json::json!({"text": format!("entry {seq}")}) };
            let kind = ["model_request", "model_response", "tool_call", "note", "note"][seq as usize - 1];
            let (status, put) = put_json_as(&fixture.app, Some(&grant), &format!("/repos/{repo}/agent-runs/{run_id}/journal/{seq}"), serde_json::json!({"kind": kind, "round": 1, "body": body})).await;
            assert_eq!(status, StatusCode::OK, "{put}");
        }

        // A reader of the repository: the PAT of the fixture's subject (an owner), by REST and by MCP.
        let owner_token = auth::pat::create(&pool, &fixture.subject, "reader", None).await.unwrap().token;
        let owner_rest = basic(&owner_token);
        let owner_mcp = format!("Bearer {owner_token}");
        let journal = |run: Uuid, query: &str| format!("/repos/{repo}/agent-runs/{run}/journal{query}");

        // Pages of two follow each other to the end: every seq once, in order, the cut entry marked, nothing between pages lost.
        let mut seen = Vec::new();
        let mut after = 0;
        let mut pages = 0;
        loop {
            let (status, page) = get_json_as(&fixture.app, Some(&owner_rest), &journal(run_id, &format!("?after_seq={after}&limit=2"))).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            pages += 1;
            for entry in page["entries"].as_array().unwrap() {
                seen.push((entry["seq"].as_i64().unwrap(), entry["kind"].as_str().unwrap().to_owned(), entry["truncated"].as_bool().unwrap()));
            }
            assert_eq!(page["run"], serde_json::json!({"enabled": true, "incomplete": false, "first_missing_seq": null}));
            match page["next_after_seq"].as_i64() {
                Some(next) => after = next as i32,
                None => break,
            }
        }
        assert_eq!(pages, 3);
        assert_eq!(seen.iter().map(|(seq, _, _)| *seq).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(seen.iter().map(|(_, kind, _)| kind.as_str()).collect::<Vec<_>>(), ["model_request", "model_response", "tool_call", "note", "note"]);
        assert_eq!(seen.iter().map(|(_, _, truncated)| *truncated).collect::<Vec<_>>(), [false, false, true, false, false]);
        let (_, first) = get_json_as(&fixture.app, Some(&owner_rest), &journal(run_id, "?limit=1")).await;
        assert_eq!(first["entries"][0]["body"], serde_json::json!({"text": "entry 1"}), "the body of the entry, not its envelope");
        assert!(first["next_after_seq"].is_number());

        // The same page through the MCP tool.
        let sid = mcp_initialize(&fixture.app).await;
        let mcp_page = output(&mcp_call_tool(&fixture.app, &sid, Some(&owner_mcp), "get_agent_run_journal", serde_json::json!({"repo_id": repo, "run_id": run_id, "after_seq": 3, "limit": 5})).await);
        assert_eq!(mcp_page["entries"].as_array().unwrap().iter().map(|e| e["seq"].as_i64().unwrap()).collect::<Vec<_>>(), [4, 5]);
        assert!(mcp_page["next_after_seq"].is_null());

        // Who may read: for each caller and each run, the journal answers as reading the run does, in each channel.
        let stranger_token = auth::pat::create(&pool, "somebody-else", "stranger", None).await.unwrap().token;
        let callers = [("owner", owner_rest.clone(), owner_mcp.clone()), ("stranger", basic(&stranger_token), format!("Bearer {stranger_token}")), ("anonymous", String::new(), String::new())];
        let mut matrix = Vec::new();
        for (who, rest, mcp) in &callers {
            let auth_header = (!rest.is_empty()).then_some(rest.as_str());
            let mcp_header = (!mcp.is_empty()).then_some(mcp.as_str());
            for target in [run_id, off_run, Uuid::new_v4()] {
                let (run_status, _) = get_json_as(&fixture.app, auth_header, &format!("/repos/{repo}/agent-runs/{target}")).await;
                let (journal_status, _) = get_json_as(&fixture.app, auth_header, &journal(target, "")).await;
                assert_eq!(journal_status, run_status, "REST: {who} reading the journal of {target} must get what reading the run gets");
                let sid = mcp_initialize(&fixture.app).await;
                let run_answer = mcp_call_tool(&fixture.app, &sid, mcp_header, "get_agent_run", serde_json::json!({"repo_id": repo, "run_id": target})).await;
                let journal_answer = mcp_call_tool(&fixture.app, &sid, mcp_header, "get_agent_run_journal", serde_json::json!({"repo_id": repo, "run_id": target})).await;
                let denied = |answer: &serde_json::Value| answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true);
                assert_eq!(denied(&journal_answer), denied(&run_answer), "MCP: {who} reading the journal of {target}: {journal_answer} vs the run: {run_answer}");
                matrix.push((*who, target == run_id, run_status.as_u16(), denied(&journal_answer)));
            }
        }
        assert!(matrix.contains(&("owner", true, 200, false)), "{matrix:?}");
        assert!(matrix.iter().filter(|(who, ..)| *who == "stranger").all(|(_, _, status, mcp_denied)| *status != 200 && *mcp_denied), "a stranger reads no journal in either channel: {matrix:?}");
        assert!(matrix.iter().filter(|(who, ..)| *who == "anonymous").all(|(_, _, status, mcp_denied)| *status == 401 && *mcp_denied), "{matrix:?}");

        // A run created before the journal was on has an empty journal and says it is off.
        let (status, empty) = get_json_as(&fixture.app, Some(&owner_rest), &journal(off_run, "")).await;
        assert_eq!((status, empty["entries"].as_array().map(Vec::len), empty["run"]["enabled"].clone()), (StatusCode::OK, Some(0), serde_json::json!(false)), "{empty}");

        // An object that changed in the store is not shown as the entry it was.
        let key: String = sqlx::query_scalar("SELECT blob_key FROM agent_run_journal_entry WHERE run_id = $1 AND seq = 2").bind(run_id).fetch_one(&pool).await.unwrap();
        let tampered: std::io::Result<bytes::Bytes> = Ok(bytes::Bytes::from_static(br#"{"kind":"model_response","round":1,"body":{"text":"FORGED"}}"#));
        state.blob_store.put_stream(&key, Box::pin(futures::stream::iter(vec![tampered]))).await.unwrap();
        let (_, after_tamper) = get_json_as(&fixture.app, Some(&owner_rest), &journal(run_id, "?after_seq=1&limit=1")).await;
        let entry = &after_tamper["entries"][0];
        assert!(entry["body"].is_null() && entry["error"].as_str().is_some_and(|e| e.contains("read back")), "{entry}");
        assert!(!after_tamper.to_string().contains("FORGED"));
    }

    /// agent-images-and-run-journal 2.7 (REQ-ATH-002): the history of a task that ran three times reads page by page, by REST and by the MCP
    /// tool, with the events of EVERY run in order, each run event marked with the state of its journal (written / not written because the
    /// setting was off or the journals are gone) and never carrying a body; a person without the right to read the task gets nothing, and the
    /// bodies stay behind the run's own tool, which a grant bound to another run cannot open.
    #[tokio::test]
    async fn the_history_of_a_task_of_three_runs_is_read_by_page_in_both_channels_without_the_journal_bodies() {
        let fixture = proposal_fixture(false).await;
        let (pool, state) = (fixture.pool.clone(), fixture.state.clone());
        let repo = fixture.repo_id.as_uuid();
        let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo).fetch_one(&pool).await.unwrap();
        let set_journal = |enabled: bool| {
            let state = state.clone();
            async move { state.organizations.set_journal_settings(common::OrgId::new(org_id), metadata::AgentRunJournalSettings { enabled, retention_days: 30 }).await.unwrap() }
        };
        let agent = fixture.agent_bearer.clone();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id: Uuid = output(&call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "three runs", "repository_change_id": change_id})).await)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let new_run = || async {
            let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "history-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
            (run["id"].as_str().unwrap().parse::<Uuid>().unwrap(), run["grant_token"].as_str().unwrap().to_owned())
        };
        let set_status = |run: Uuid, status: &'static str| {
            let pool = pool.clone();
            async move { sqlx::query("UPDATE agent_run SET status = $2, started_at = COALESCE(started_at, now()) WHERE id = $1").bind(run).bind(status).execute(&pool).await.unwrap() }
        };

        // Run A wrote a journal with a recognisable prompt; B ran with the setting off; C ran with it on and its journal is gone.
        set_journal(true).await;
        let (run_a, grant_a) = new_run().await;
        set_status(run_a, "running").await;
        for seq in 1..=2 {
            let (status, put) = put_json_as(&fixture.app, Some(&basic(&grant_a)), &format!("/repos/{repo}/agent-runs/{run_a}/journal/{seq}"), serde_json::json!({"kind": "note", "body": {"text": "SECRET-PROMPT-OF-RUN-A"}})).await;
            assert_eq!(status, StatusCode::OK, "{put}");
        }
        set_status(run_a, "failed").await;
        set_journal(false).await;
        let (run_b, _) = new_run().await;
        set_status(run_b, "running").await;
        set_status(run_b, "failed").await;
        set_journal(true).await;
        let (run_c, grant_c) = new_run().await;
        set_status(run_c, "running").await;
        set_status(run_c, "completed").await;

        let owner_token = auth::pat::create(&pool, &fixture.subject, "reader", None).await.unwrap().token;
        let (owner_rest, owner_mcp) = (basic(&owner_token), format!("Bearer {owner_token}"));
        let history = |query: &str| format!("/repos/{repo}/tasks/{task_id}/history{query}");

        // Every run is in the history, in order, each run event marked with the state of its journal.
        let (status, full) = get_json_as(&fixture.app, Some(&owner_rest), &history("")).await;
        assert_eq!(status, StatusCode::OK, "{full}");
        let events = full["events"].as_array().unwrap();
        let seqs: Vec<i64> = events.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "oldest first: {seqs:?}");
        let started: Vec<String> = events.iter().filter(|e| e["kind"] == "run_started").map(|e| e["run_id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(started, [run_a, run_b, run_c].map(|r| r.to_string()), "the events of every run, not the last one only: {full}");
        let mark = |run: Uuid| events.iter().find(|e| e["kind"] == "run_started" && e["run_id"] == run.to_string()).unwrap()["journal"].clone();
        assert_eq!(mark(run_a), serde_json::json!({"enabled": true, "incomplete": false, "entries": 2, "state": "written"}));
        assert_eq!(mark(run_b), serde_json::json!({"enabled": false, "incomplete": false, "entries": 0, "state": "not_written"}), "the setting was off");
        assert_eq!(mark(run_c), serde_json::json!({"enabled": true, "incomplete": false, "entries": 0, "state": "not_written"}), "enabled, but nothing to open");
        assert!(events.iter().filter(|e| e["run_id"].is_null()).all(|e| e["journal"].is_null()), "only run events carry a journal mark");
        assert!(!full.to_string().contains("SECRET-PROMPT-OF-RUN-A"), "the history never carries a journal body: {full}");

        // Pages of two follow one another to the same events, none lost or repeated.
        let mut paged = Vec::new();
        let mut after = 0;
        loop {
            let (status, page) = get_json_as(&fixture.app, Some(&owner_rest), &history(&format!("?after_seq={after}&limit=2"))).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            assert!(page["events"].as_array().unwrap().len() <= 2);
            paged.extend(page["events"].as_array().unwrap().iter().map(|e| e["seq"].as_i64().unwrap()));
            match page["next_after_seq"].as_i64() {
                Some(next) => after = next as i32,
                None => break,
            }
        }
        assert_eq!(paged, seqs);

        // The MCP tool gives the same page.
        let sid = mcp_initialize(&fixture.app).await;
        let mcp_page = output(&mcp_call_tool(&fixture.app, &sid, Some(&owner_mcp), "get_task_history", serde_json::json!({"repo_id": repo, "task_id": task_id, "after_seq": seqs[2], "limit": 3})).await);
        assert_eq!(mcp_page["events"].as_array().unwrap().iter().map(|e| e["seq"].as_i64().unwrap()).collect::<Vec<_>>(), seqs[3..6]);
        assert_eq!(mcp_page["next_after_seq"].as_i64(), Some(seqs[5]));

        // A person who cannot read the task gets nothing, in either channel; an unknown task is not found.
        let stranger_token = auth::pat::create(&pool, "somebody-else", "stranger", None).await.unwrap().token;
        let (status, _) = get_json_as(&fixture.app, Some(&basic(&stranger_token)), &history("")).await;
        assert_ne!(status, StatusCode::OK);
        let denied = mcp_call_tool(&fixture.app, &sid, Some(&format!("Bearer {stranger_token}")), "get_task_history", serde_json::json!({"repo_id": repo, "task_id": task_id})).await;
        assert!(denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true), "{denied}");
        let (status, _) = get_json_as(&fixture.app, Some(&owner_rest), &format!("/repos/{repo}/tasks/{}/history", Uuid::new_v4())).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // The bodies are behind the run: the journal of run A opens for a reader of it, and not for a grant bound to run C.
        let (status, journal) = get_json_as(&fixture.app, Some(&owner_rest), &format!("/repos/{repo}/agent-runs/{run_a}/journal")).await;
        assert_eq!((status, journal["entries"][0]["body"]["text"].clone()), (StatusCode::OK, serde_json::json!("SECRET-PROMPT-OF-RUN-A")), "{journal}");
        let other = mcp_call_tool(&fixture.app, &sid, Some(&format!("Bearer {grant_c}")), "get_agent_run_journal", serde_json::json!({"repo_id": repo, "run_id": run_a})).await;
        assert!(other["error"].is_object() || other["result"]["isError"] == serde_json::json!(true), "a grant bound to run C reads no journal of run A: {other}");
        assert!(!other.to_string().contains("SECRET-PROMPT-OF-RUN-A"));
    }

    #[tokio::test]
    async fn managed_start_diagnostics_project_identically_to_task_and_run_reads() {
        let fixture = proposal_fixture(false).await;
        let pool = fixture.pool.clone();
        let repo = fixture.repo_id.as_uuid();
        let agent = fixture.agent_bearer.clone();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id: Uuid = output(&call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "diagnostic projection", "repository_change_id": change_id})).await)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let make_run = |harness: &'static str| {
            let agent = agent.clone();
            let change_id = change_id.clone();
            let call = &call;
            async move {
                output(&call(agent, "create_agent_run", serde_json::json!({"repo_id": repo, "harness": harness, "agent_task_id": task_id, "repository_change_id": change_id})).await)["id"].as_str().unwrap().parse::<Uuid>().unwrap()
            }
        };
        let managed_run = make_run("managed").await;
        let manual_run = make_run("codex").await;
        sqlx::query("SELECT agent_task_event_add($1, 'diagnostic', NULL, 'controller', $2)")
            .bind(task_id)
            .bind(serde_json::json!({"code":"no_eligible_profile","stage":"profile_selection","retryable":true,"next_action":"retry_after_profile_change"}))
            .execute(&pool).await.unwrap();
        sqlx::query("SELECT agent_task_event_add($1, 'diagnostic', $2, 'controller', $3)")
            .bind(task_id).bind(managed_run)
            .bind(serde_json::json!({"code":"provider_limit","stage":"provider_limit","retryable":true,"next_action":"wait_until_retry","last_progress_at":null,"retry_at":"2026-10-15T07:00:00Z","operation_key":"internal-operation-secret","raw_error":"MUST-NOT-LEAK"}))
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO managed_dispatch_evaluation (repo_id, task_id, dedup_key, state, explanation) VALUES ($1, $2, 'private-profile-fixture', 'waiting', $3)")
            .bind(repo).bind(task_id)
            .bind(serde_json::json!({
                "reason":"no_profile_for_stack: kotlin",
                "excluded_candidates":[
                    "private-profile@7:missing_capability:stack:kotlin",
                    "private-profile@7:invalid_credential_ref:vault://private-org/worker-token",
                    "another-private-profile@1:role_mismatch"
                ]
            }))
            .execute(&pool).await.unwrap();

        let owner_token = auth::pat::create(&pool, &fixture.subject, "diagnostic projection reader", None).await.unwrap().token;
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{owner_token}")));
        let (status, rest_task) = get_json_as(&fixture.app, Some(&basic), &format!("/repos/{repo}/tasks/{task_id}/history")).await;
        assert_eq!(status, StatusCode::OK, "{rest_task}");
        let session = mcp_initialize(&fixture.app).await;
        let mcp_task = output(&mcp_call_tool(&fixture.app, &session, Some(&format!("Bearer {owner_token}")), "get_task_history", serde_json::json!({"repo_id":repo,"task_id":task_id})).await);
        assert_eq!(rest_task["diagnostics"], mcp_task["diagnostics"]);
        assert_eq!(rest_task["diagnostics"]["status"], "present");
        assert_eq!(rest_task["diagnostics"]["events"][0]["code"], "no_eligible_profile");
        assert_eq!(rest_task["diagnostics"]["events"][1]["code"], "provider_limit");
        assert_eq!(rest_task["dispatch_evaluation"]["reason"], "no_profile_for_stack");
        assert_eq!(rest_task["dispatch_evaluation"]["excluded_candidates"].as_array().unwrap().len(), 3);
        assert_eq!(rest_task["dispatch_evaluation"]["excluded_candidates"].as_array().unwrap().iter().find(|entry| entry["reason"] == "missing_capability").unwrap()["count"], 1);
        assert_eq!(rest_task["dispatch_evaluation"], mcp_task["dispatch_evaluation"]);
        assert!(!rest_task.to_string().contains("private-profile"), "unexpected private profile data in task history: {rest_task}");
        assert!(!rest_task.to_string().contains("worker-token"));
        let (status, dispatch) = get_json_as(&fixture.app, Some(&basic), &format!("/repos/{repo}/tasks/{task_id}/dispatch-evaluation")).await;
        assert_eq!(status, StatusCode::OK, "{dispatch}");
        assert_eq!(dispatch["explanation"]["reason"], "no_profile_for_stack");
        assert!(!dispatch.to_string().contains("private-profile"));
        assert!(!dispatch.to_string().contains("worker-token"));
        let pre_run_event = rest_task["events"].as_array().unwrap().iter()
            .find(|event| event["kind"] == "diagnostic" && event["run_id"].is_null()).unwrap();
        assert_eq!(pre_run_event["diagnostic"]["code"], "no_eligible_profile");
        assert!(!rest_task.to_string().contains("MUST-NOT-LEAK"));
        assert!(!mcp_task.to_string().contains("internal-operation-secret"));

        let (status, rest_run) = get_json_as(&fixture.app, Some(&basic), &format!("/repos/{repo}/agent-runs/{managed_run}")).await;
        assert_eq!(status, StatusCode::OK, "{rest_run}");
        let mcp_run = output(&mcp_call_tool(&fixture.app, &session, Some(&format!("Bearer {owner_token}")), "get_agent_run", serde_json::json!({"repo_id":repo,"run_id":managed_run})).await);
        assert_eq!(rest_run["diagnostics"], mcp_run["diagnostics"]);
        assert_eq!(rest_run["diagnostics"]["events"][0]["next_action"], "wait_until_retry");
        assert!(!rest_run.to_string().contains("MUST-NOT-LEAK"));

        let (status, manual) = get_json_as(&fixture.app, Some(&basic), &format!("/repos/{repo}/agent-runs/{manual_run}")).await;
        assert_eq!(status, StatusCode::OK, "{manual}");
        assert_eq!(manual["diagnostics"]["status"], "manual");
        assert!(manual["diagnostics"]["events"].as_array().unwrap().is_empty());
        let mcp_manual = output(&mcp_call_tool(&fixture.app, &session, Some(&format!("Bearer {owner_token}")), "get_agent_run", serde_json::json!({"repo_id":repo,"run_id":manual_run})).await);
        assert_eq!(manual["diagnostics"], mcp_manual["diagnostics"]);
    }

    /// agent-images-and-run-journal 2.5 (REQ-ARJ-004): retention removes expired bodies but preserves explicit tombstone rows; switching
    /// the setting off removes nothing by itself; "Delete journals" removes every entry of the organization -- bodies and rows -- leaves the
    /// runs, leaves another organization's journals, and is for a person who administers.
    #[tokio::test]
    async fn a_journal_is_removed_with_its_bodies_by_term_and_on_request_and_only_in_its_organization() {
        // Two organizations, each with a run that wrote four entries through the real route into the real object store.
        async fn journaled_run(fixture: &ProposalFixture) -> (Uuid, Uuid, String) {
            let repo = fixture.repo_id.as_uuid();
            let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo).fetch_one(&fixture.pool).await.unwrap();
            fixture.state.organizations.set_journal_settings(common::OrgId::new(org_id), metadata::AgentRunJournalSettings { enabled: true, retention_days: 7 }).await.unwrap();
            let session = mcp_initialize(&fixture.app).await;
            let created = mcp_call_tool(&fixture.app, &session, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "retention-test"})).await;
            let run = created["result"]["structuredContent"].clone();
            let run_id: Uuid = run["id"].as_str().unwrap().parse().unwrap();
            let grant = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", run["grant_token"].as_str().unwrap())));
            for seq in 1..=4 {
                let (status, put) = put_json_as(&fixture.app, Some(&grant), &format!("/repos/{repo}/agent-runs/{run_id}/journal/{seq}"), serde_json::json!({"kind": "note", "body": {"n": seq}})).await;
                assert_eq!(status, StatusCode::OK, "{put}");
            }
            (org_id, run_id, grant)
        }
        let (mine, other) = (proposal_fixture(false).await, proposal_fixture(false).await);
        let (org, run, _) = journaled_run(&mine).await;
        let (other_org, other_run, _) = journaled_run(&other).await;
        let (pool, blobs) = (mine.pool.clone(), mine.state.blob_store.clone());
        let keys = |run: Uuid| {
            let pool = pool.clone();
            async move { sqlx::query_as::<_, (i32, String)>("SELECT seq, blob_key FROM agent_run_journal_entry WHERE run_id = $1 ORDER BY seq").bind(run).fetch_all(&pool).await.unwrap() }
        };
        let held = |keys: Vec<(i32, String)>| {
            let blobs = blobs.clone();
            async move {
                let mut present = Vec::new();
                for (seq, key) in keys {
                    if blobs.stat(&key).await.is_ok() {
                        present.push(seq);
                    }
                }
                present
            }
        };
        let age = |run: Uuid, seq: i32, days: i32| {
            let pool = pool.clone();
            async move { sqlx::query("UPDATE agent_run_journal_entry SET recorded_at = now() - make_interval(days => $3) WHERE run_id = $1 AND seq = $2").bind(run).bind(seq).bind(days).execute(&pool).await.unwrap(); }
        };
        let all_keys = keys(run).await;
        assert_eq!(held(all_keys.clone()).await, [1, 2, 3, 4], "the bodies are in the store");

        // By term: entries 1 and 2 are older than the 7 days of the organization, 3 is not, 4 is new. Both halves go, for the two only.
        age(run, 1, 10).await;
        age(run, 2, 8).await;
        age(run, 3, 3).await;
        age(other_run, 1, 10).await; // another organization's term is its own: also 7 days here, so it goes too
        assert_eq!(agent_run_journal_retention::purge_expired(&pool, &blobs).await.unwrap(), 3);
        assert_eq!(keys(run).await.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [1, 2, 3, 4], "expired entries keep their journal links");
        let tombstones: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_journal_entry WHERE run_id = $1 AND deleted_at IS NOT NULL").bind(run).fetch_one(&pool).await.unwrap();
        assert_eq!(tombstones, 2, "expired links are marked as deleted");
        assert_eq!(held(all_keys.clone()).await, [3, 4], "and so are their bodies in the object store, not only the index");

        // Switching the setting off removes nothing by itself, and the term keeps running for what was written.
        mine.state.organizations.set_journal_settings(common::OrgId::new(org), metadata::AgentRunJournalSettings { enabled: false, retention_days: 7 }).await.unwrap();
        assert_eq!(agent_run_journal_retention::purge_expired(&pool, &blobs).await.unwrap(), 0);
        assert_eq!(held(all_keys.clone()).await, [3, 4]);
        age(run, 3, 30).await;
        assert_eq!(agent_run_journal_retention::purge_expired(&pool, &blobs).await.unwrap(), 1, "an entry past the term goes though the journal is off now");

        // "Delete journals": a person who administers; an agent token is refused; the other organization is untouched; the runs stay.
        let uri = |org: Uuid| format!("/orgs/{org}/agent-run-journal/entries");
        let owner_token = auth::pat::create(&pool, &mine.subject, "owner", None).await.unwrap().token;
        let human = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{owner_token}")));
        let (status, journal) = get_json_as(&mine.app, Some(&human), &format!("/repos/{}/agent-runs/{run}/journal", mine.repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "{journal}");
        assert_eq!(journal["entries"][0]["error"], "entry expired by retention policy", "the retained sequence link exposes a tombstone");
        let stranger_token = auth::pat::create(&pool, "somebody-else", "stranger", None).await.unwrap().token;
        let stranger = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{stranger_token}")));
        let delete = |auth: String, org: Uuid| {
            let app = mine.app.clone();
            async move { delete_as(&app, Some(&auth), &uri(org)).await }
        };
        assert_eq!(delete(stranger, org).await.0, StatusCode::FORBIDDEN, "someone who does not administer the organization");
        assert_eq!(keys(run).await.len(), 4, "a refused request deletes nothing");
        let (status, deleted) = delete(human.clone(), org).await;
        assert_eq!((status, deleted["deleted"].as_u64()), (StatusCode::OK, Some(4)), "{deleted}");
        assert!(keys(run).await.is_empty());
        assert_eq!(held(all_keys).await, Vec::<i32>::new(), "no body of the organization is left");
        let other_keys = keys(other_run).await;
        assert_eq!(other_keys.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [1, 2, 3, 4], "another organization's journal links are not touched");
        assert_eq!(held(other_keys).await, [2, 3, 4]);
        let (status, still_there) = get_json_as(&mine.app, Some(&human), &format!("/repos/{}/agent-runs/{run}", mine.repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "the run stays: {still_there}");
        assert_ne!(other_org, org);
    }

    /// D17, REQ-ARI-003: a profile that names no image of the catalog does not run. The feed gives the controller such a profile as not ready
    /// with the reason `no_image` and no reference to run; a profile with an image is ready with the image's reference. And the routes do not
    /// let one in: a direct write with only an `image_digest`, an edit of the old profile that changes nothing but a flag, and a catalog import
    /// all end in a refusal that says to choose an image -- the check is not the form's alone.
    #[tokio::test]
    async fn a_profile_without_an_image_is_not_ready_in_the_feed_and_the_routes_refuse_to_write_one() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "No Image", common::OrgSlug::new(format!("noimg_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-n", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-n").await;
        let s = Uuid::new_v4().simple().to_string();
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let body = |image: Option<&str>| {
            let mut body = serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256});
            if let Some(image) = image { body["image"] = serde_json::json!(image); }
            body
        };
        let modern = state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, &format!("modern-{s}"), &body(Some(&image)), "test").await.unwrap();
        // The row as the platform of before wrote it: a digest string, no image.
        let old_slug = format!("old-{s}");
        let old = state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, &old_slug, &body(Some(&image)), "test").await.unwrap();
        let mut legacy = body(None);
        legacy["image_digest"] = serde_json::json!("old/worker@sha256:abc");
        sqlx::query("UPDATE catalog_entity_version SET body = $2 WHERE entity_id = $1 AND version = 1").bind(old.id).bind(&legacy).execute(&pool).await.unwrap();
        let app = build_app(state);

        let request = Request::builder().method("GET").uri("/agent-catalog").header("authorization", &admin).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let feed: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        let profile = |slug: &str| feed["profiles"].as_array().unwrap().iter().find(|p| p["id"] == slug).cloned().unwrap_or_else(|| panic!("{slug} is in the feed"));
        let (running, stopped) = (profile(&format!("modern-{s}")), profile(&old_slug));
        assert_eq!((running["ready"].clone(), running["unready_reason"].clone()), (serde_json::json!(true), serde_json::Value::Null));
        assert!(running["image_digest"].as_str().unwrap().contains("@sha256:"), "a profile with an image runs its reference: {running}");
        assert_eq!((stopped["ready"].clone(), stopped["unready_reason"].clone()), (serde_json::json!(false), serde_json::json!("no_image")), "{stopped}");
        assert_eq!(stopped["image_digest"], "", "the old string runs nothing: {stopped}");

        // The routes: a direct write with only a digest, and an edit of the old profile that changes only a flag.
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let mut direct = body(None);
        direct["image_digest"] = serde_json::json!("old/worker@sha256:abc");
        let (status, message) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "profile", "slug": format!("direct-{s}"), "body": direct})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
        assert!(message.to_string().contains("choose one"), "{message}");
        let mut toggled = legacy.clone();
        toggled["ready"] = serde_json::json!(false);
        let (status, message) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{}", old.id), serde_json::json!({"expected_version": 1, "body": toggled})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
        // With an image chosen the old profile is saved again and runs.
        let (status, saved) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{}", old.id), serde_json::json!({"expected_version": 1, "body": body(Some(&image))})).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let _ = modern;
    }

    /// agent-images-and-run-journal 1.6 (REQ-ARI-004): the catalog the controller polls carries each organization's stack dictionary and, for
    /// a profile that runs an image, the image's stack tags as `stack:<tag>` capabilities; editing the dictionary changes the ETag, so the
    /// controller refetches and a tag that became a stack tag is a requirement from the next dispatch.
    #[tokio::test]
    async fn the_agent_catalog_carries_the_stack_dictionary_and_the_images_stacks() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Stacks", common::OrgSlug::new(format!("stacks_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-s", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-s").await;
        let s = Uuid::new_v4().simple().to_string();
        let org_id = org.as_uuid();
        let make = |kind: metadata::CatalogKind, slug: String, body: serde_json::Value| {
            let state = state.clone();
            async move { state.model_catalog.create(org_id, kind, &slug, &body, "test").await.unwrap(); }
        };
        make(metadata::CatalogKind::Registry, format!("reg-{s}"), serde_json::json!({"display_name": "R", "url": "http://127.0.0.1:9", "enabled": true})).await;
        make(metadata::CatalogKind::Image, format!("img-{s}"), serde_json::json!({"display_name": "I", "registry": format!("reg-{s}"), "reference": format!("127.0.0.1:9/agents/rust@sha256:{}", "ab".repeat(32)), "stack_tags": ["rust"], "tags": ["cargo-cache"], "roles": ["coding"]})).await;
        make(metadata::CatalogKind::Profile, format!("prof-{s}"), serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": format!("img-{s}"), "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "max_model_rounds": 32, "max_tool_calls": 256})).await;
        let app = build_app(state.clone());

        let fetch = || async {
            let request = Request::builder().method("GET").uri("/agent-catalog").header("authorization", &admin).body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let etag = response.headers().get("etag").unwrap().to_str().unwrap().to_owned();
            let body: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
            (etag, body)
        };
        let (first_tag, catalog) = fetch().await;
        let dictionary = catalog["stack_dictionaries"][org_id.to_string()].as_array().expect("the organization's dictionary is served").iter().map(|t| t.as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert!(dictionary.contains(&"rust".to_owned()) && dictionary.contains(&"kotlin".to_owned()), "{dictionary:?}");
        let profile = catalog["profiles"].as_array().unwrap().iter().find(|p| p["id"] == format!("prof-{s}").as_str()).unwrap();
        let capabilities: Vec<&str> = profile["capabilities"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
        assert!(capabilities.contains(&"stack:rust") && capabilities.contains(&"coding"), "the image's stack is a capability of the profile: {capabilities:?}");
        assert!(!capabilities.contains(&"stack:cargo-cache"), "only stack tags, not the free ones: {capabilities:?}");

        // The administrator adds a tag: the controller's next conditional poll sees a different tag and a longer dictionary.
        let mut longer = dictionary.clone();
        longer.push("zig".to_owned());
        assert_eq!(put_json_as(&app, Some(&admin), &format!("/orgs/{org_id}/stack-tags"), serde_json::json!({"tags": longer})).await.0, StatusCode::OK);
        let (second_tag, catalog) = fetch().await;
        assert_ne!(first_tag, second_tag, "editing the dictionary moves the ETag");
        assert!(catalog["stack_dictionaries"][org_id.to_string()].as_array().unwrap().iter().any(|t| t == "zig"));
    }

    /// agent-task-history 2.6 (REQ-ATH-001): the history of a task is the top layer and does not depend on the detailed journal -- not on the
    /// organization's setting, not on "Delete journals", not on the journal's term.
    #[tokio::test]
    async fn the_history_of_a_task_does_not_depend_on_the_detailed_journal() {
        let fixture = proposal_fixture(false).await;
        let (pool, state) = (fixture.pool.clone(), fixture.state.clone());
        let repo = fixture.repo_id;
        let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&pool).await.unwrap();
        let history = |task: Uuid| {
            let pool = pool.clone();
            async move { metadata::agent_task_event::list(&pool, task, 0, 500).await.unwrap().into_iter().map(|e| e.kind).collect::<Vec<_>>() }
        };
        // The journal is OFF: the task is created, claimed and completed, and the history is there.
        let task = state.agent_tasks.create(Uuid::new_v4(), repo, "history task", "", metadata::agent_task::AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        state.agent_tasks.claim(task.id, "agent-1").await.unwrap();
        assert_eq!(history(task.id).await, ["created", "claimed"], "written with the journal off");

        // The journal is switched on, written, and then every journal of the organization is deleted and the setting switched off.
        state.organizations.set_journal_settings(common::OrgId::new(org_id), metadata::AgentRunJournalSettings { enabled: true, retention_days: 1 }).await.unwrap();
        let deleted = agent_run_journal_retention::purge_organization(&pool, &state.blob_store, org_id).await.unwrap();
        state.organizations.set_journal_settings(common::OrgId::new(org_id), metadata::AgentRunJournalSettings { enabled: false, retention_days: 1 }).await.unwrap();
        assert_eq!(agent_run_journal_retention::purge_expired(&pool, &state.blob_store).await.unwrap(), 0);
        state.agent_tasks.complete(task.id, "agent-1").await.unwrap();
        assert_eq!(history(task.id).await, ["created", "claimed", "completed"], "untouched by the journal, and still written after it (deleted {deleted} entries)");
    }

    /// agent-images-and-run-journal 1.3 (REQ-ARI-007) against a REAL `distribution` with several repositories and tags: the repository patterns and
    /// the tag expression select exactly what they say; a registry without a catalog is searched by the names it is given; a limit cuts and says
    /// so; an image chosen from the result is registered with the digest the tag had at that moment and stays on it when the tag is moved.
    #[tokio::test]
    async fn images_are_found_in_a_registry_by_its_filters_and_registered_pinned_to_the_digest_of_the_tag() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Discovery", common::OrgSlug::new(format!("discovery_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-d", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-d", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-d").await;
        let developer = authenticated_as(&pool, "dev-d").await;
        let app = build_app(state);
        let catalog = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string();

        // A registry with five repositories.
        let registry = crate::oci_registry::test_registry::TestRegistry::start(false).await;
        let mut rust_198_at_first = String::new();
        for (repository, tags) in [("agents/rust", vec!["1.97", "1.98", "latest", "dev"]), ("agents/node", vec!["1.0", "2.0"]), ("platform/worker-a", vec!["1.0"]), ("platform/other", vec!["1.0"]), ("misc/tool", vec!["1.0"])] {
            for tag in tags {
                let digest = registry.push_image(repository, Some(tag), &format!("{repository}:{tag}"), false).await;
                if (repository, tag) == ("agents/rust", "1.98") {
                    rust_198_at_first = digest;
                }
            }
        }
        let make_registry = |name: &str, discovery: serde_json::Value| {
            let (app, admin, catalog, url) = (app.clone(), admin.clone(), catalog.clone(), registry.url());
            let slug = format!("{name}-{s}");
            async move {
                let (status, made) = post_json_as(&app, Some(&admin), &catalog, serde_json::json!({"kind": "registry", "slug": slug, "body": {"display_name": slug, "url": url, "discovery": discovery, "enabled": true}})).await;
                assert_eq!(status, StatusCode::CREATED, "{made}");
                made["id"].as_str().unwrap().to_owned()
            }
        };
        let found = |id: String, query: &'static str| {
            let (app, admin) = (app.clone(), admin.clone());
            async move { get_json_as(&app, Some(&admin), &format!("/model-catalog/{id}/discover{query}")).await }
        };
        let listing = |body: &serde_json::Value| body["repositories"].as_array().unwrap().iter().map(|r| (r["name"].as_str().unwrap().to_owned(), r["tags"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_owned()).collect::<Vec<_>>())).collect::<Vec<_>>();

        // 1. Patterns and a tag expression take exactly what they name, nothing else.
        let filtered = make_registry("filtered", serde_json::json!({"repositories": ["agents/*"], "tag_pattern": "^1\\.", "use_catalog_api": true})).await;
        let (status, body) = found(filtered.clone(), "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(listing(&body), [("agents/node".to_owned(), vec!["1.0".to_owned()]), ("agents/rust".to_owned(), vec!["1.97".to_owned(), "1.98".to_owned()])], "{body}");
        assert_eq!((body["truncated"].clone(), body["source"].clone()), (serde_json::json!(false), serde_json::json!("catalog")));

        // 2. No filters: every repository, every tag. A pattern in the middle of a name.
        let open = make_registry("open", serde_json::json!({})).await;
        let (_, body) = found(open, "").await;
        assert_eq!(listing(&body).len(), 5, "{body}");
        let worker = make_registry("worker", serde_json::json!({"repositories": ["platform/worker-*"]})).await;
        assert_eq!(listing(&found(worker, "").await.1), [("platform/worker-a".to_owned(), vec!["1.0".to_owned()])]);

        // 3. A registry without a catalog: only the names it was given are asked about -- `platform/other` exists but was not named.
        let by_names = make_registry("names", serde_json::json!({"repositories": ["platform/worker-a", "agents/rust"], "use_catalog_api": false, "tag_pattern": "^1\\.9"})).await;
        let (_, body) = found(by_names, "").await;
        assert_eq!(body["source"], "names");
        assert_eq!(listing(&body), [("agents/rust".to_owned(), vec!["1.97".to_owned(), "1.98".to_owned()])], "{body}");

        // 4. A limit cuts the answer and says so.
        let (_, cut) = found(filtered.clone(), "?max_repositories=1").await;
        assert_eq!((cut["truncated"].clone(), listing(&cut).len()), (serde_json::json!(true), 1), "{cut}");
        let (_, cut_tags) = found(filtered.clone(), "?max_tags=1").await;
        assert_eq!(cut_tags["truncated"], true, "{cut_tags}");
        assert!(cut_tags["repositories"].as_array().unwrap().iter().any(|r| r["tags_truncated"] == true), "{cut_tags}");

        // 5. Only an administrator searches.
        let (status, _) = get_json_as(&app, Some(&developer), &format!("/model-catalog/{filtered}/discover")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // 6. Register `agents/rust:1.98` by choice: the digest is the one the tag has now; the tag is kept for information only.
        let register = format!("/orgs/{}/agent-images/register", org.as_uuid());
        let chosen = serde_json::json!({"registry": format!("filtered-{s}"), "repository": "agents/rust", "tag": "1.98", "slug": format!("rust-198-{s}"), "display_name": "Rust 1.98", "stack_tags": ["rust"], "roles": ["coding"]});
        let (status, image) = post_json_as(&app, Some(&admin), &register, chosen.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{image}");
        let digest_then = image["body"]["verified_digest"].as_str().unwrap().to_owned();
        assert_eq!(image["body"]["reference"], format!("{}/agents/rust@{digest_then}", registry.host()).as_str(), "{image}");
        assert_eq!(image["body"]["source_tag"], "1.98");
        assert_eq!(digest_then, rust_198_at_first, "the digest of the tag the person chose, not of another");

        // The tag is moved to other content in the registry: the registered image stays on the digest it was registered with.
        let digest_now = registry.push_image("agents/rust", Some("1.98"), "something else entirely", false).await;
        assert_ne!(digest_now, digest_then, "the tag really moved");
        let (_, kept) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{}", image["id"].as_str().unwrap())).await;
        assert_eq!(kept["body"]["reference"], image["body"]["reference"], "the image does not follow the tag");
        let (_, again) = post_json_as(&app, Some(&admin), &register, serde_json::json!({"registry": format!("filtered-{s}"), "repository": "agents/rust", "tag": "1.98", "slug": format!("rust-198b-{s}"), "display_name": "Rust 1.98 (moved)", "stack_tags": ["rust"], "roles": ["coding"]})).await;
        assert_eq!(again["body"]["verified_digest"], digest_now.as_str(), "a registration made after the move pins the new digest");

        // 7. A tag the registry does not have, and a registration by a person who does not administer, are refused.
        let (status, missing) = post_json_as(&app, Some(&admin), &register, serde_json::json!({"registry": format!("filtered-{s}"), "repository": "agents/rust", "tag": "9.9", "slug": format!("nope-{s}"), "display_name": "n", "roles": ["coding"]})).await;
        assert!(status == StatusCode::UNPROCESSABLE_ENTITY && missing.to_string().contains("not in the registry"), "{status} {missing}");
        let (status, _) = post_json_as(&app, Some(&developer), &register, chosen).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// registry-bearer-auth 1.2 (REQ-ARI-009) through the routes: a registry that asks for a token, with the token service in its settings, is
    /// searched, its image is registered by tag and an image is saved with its digest checked; the same registry without those settings, and with
    /// a wrong password, is refused with a reason that says what to change.
    #[tokio::test]
    async fn a_registry_that_asks_for_a_token_is_searched_and_its_images_are_checked_through_the_service_in_its_settings() {
        use crate::oci_registry::test_registry::{PASSWORD, USER};
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Token Registry", common::OrgSlug::new(format!("token_reg_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-t", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-t").await;
        let app = build_app(state);
        let catalog = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string();

        let issuer = crate::oci_registry::token_service::TokenIssuer::new();
        let service = crate::oci_registry::token_service::TokenService::start(&issuer, Some((USER, PASSWORD)), "token").await;
        let registry = crate::oci_registry::test_registry::TestRegistry::start_with_tokens(&issuer, &service.url()).await;
        let digest = registry.push_image("agents/node", Some("1.0"), "token-registry", false).await;
        for (name, value) in [(format!("good-{s}"), format!("{USER}:{PASSWORD}")), (format!("bad-{s}"), format!("{USER}:wrong-password"))] {
            assert_eq!(put_json_as(&app, Some(&admin), &format!("/orgs/{}/model-catalog-secrets/{name}", org.as_uuid()), serde_json::json!({"value": value})).await.0, StatusCode::OK);
        }
        let secret_ref = |name: String| serde_json::json!({"store": "platform", "name": name, "version": 1});
        let make_registry = |name: &str, secret: String, login: serde_json::Value| {
            let (app, admin, catalog, url) = (app.clone(), admin.clone(), catalog.clone(), registry.url());
            let slug = format!("{name}-{s}");
            let secret = secret_ref(secret);
            async move {
                let mut body = serde_json::json!({"display_name": slug, "url": url, "secret_ref": secret, "enabled": true});
                body.as_object_mut().unwrap().extend(login.as_object().unwrap().clone());
                let (status, made) = post_json_as(&app, Some(&admin), &catalog, serde_json::json!({"kind": "registry", "slug": slug, "body": body})).await;
                assert_eq!(status, StatusCode::CREATED, "{made}");
                made["id"].as_str().unwrap().to_owned()
            }
        };
        let login = serde_json::json!({"login_type": "basic", "login_url": service.url()});
        let good = make_registry("good", format!("good-{s}"), login.clone()).await;
        let _bad = make_registry("bad", format!("bad-{s}"), login).await;
        let bare = make_registry("bare", format!("good-{s}"), serde_json::json!({})).await;
        // registry-auth-followups 2.1: an OAuth2 service (POST only) beside the first one, the registry saved with the type in capitals and no field.
        let oauth_service = crate::oci_registry::token_service::TokenService::start(&issuer, Some((USER, PASSWORD)), "access_token").await.oauth2();
        let oauth = make_registry("oauth", format!("good-{s}"), serde_json::json!({"login_type": "OAuth2", "login_url": oauth_service.url()})).await;

        // Search: the catalog and the tags are read through the token.
        let (status, found) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{good}/discover")).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["repositories"][0]["name"], "agents/node", "{found}");
        assert_eq!(found["repositories"][0]["tags"], serde_json::json!(["1.0"]), "{found}");

        let (status, found) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{oauth}/discover")).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["repositories"][0]["tags"], serde_json::json!(["1.0"]), "{found}");
        assert!(!oauth_service.hits().is_empty() && oauth_service.hits().iter().all(|hit| hit.method == "POST"), "{:?}", oauth_service.hits());

        // Register by tag, and save an image by digest: both ask the registry for the manifest through a token.
        let register = format!("/orgs/{}/agent-images/register", org.as_uuid());
        let (status, image) = post_json_as(&app, Some(&admin), &register, serde_json::json!({"registry": format!("good-{s}"), "repository": "agents/node", "tag": "1.0", "slug": format!("node-{s}"), "display_name": "Node", "roles": ["coding"]})).await;
        assert_eq!(status, StatusCode::CREATED, "{image}");
        assert_eq!(image["body"]["verified_digest"], digest.as_str());
        let reference = format!("{}/agents/node@{digest}", registry.host());
        let (status, saved) = post_json_as(&app, Some(&admin), &catalog, serde_json::json!({"kind": "image", "slug": format!("node-d-{s}"), "body": {"display_name": "Node by digest", "registry": format!("good-{s}"), "reference": reference, "roles": ["coding"]}})).await;
        assert_eq!(status, StatusCode::CREATED, "{saved}");
        assert_eq!(saved["body"]["verified_digest"], digest.as_str());

        // Refusals: the reason names what to change, and nothing is saved.
        let (status, refused) = get_json_as(&app, Some(&admin), &format!("/model-catalog/{bare}/discover")).await;
        assert!(status == StatusCode::UNPROCESSABLE_ENTITY && refused.to_string().contains("set login_type and login_url"), "{status} {refused}");
        let (status, refused) = post_json_as(&app, Some(&admin), &register, serde_json::json!({"registry": format!("bad-{s}"), "repository": "agents/node", "tag": "1.0", "slug": format!("node-bad-{s}"), "display_name": "Bad", "roles": ["coding"]})).await;
        assert!(status == StatusCode::UNPROCESSABLE_ENTITY && refused.to_string().contains("token service") && refused.to_string().contains("rejected the credentials"), "{status} {refused}");
        assert!(!refused.to_string().contains("wrong-password"), "{refused}");
        let (_, listed) = get_json_as(&app, Some(&admin), &format!("{catalog}?kind=image")).await;
        assert!(!listed.to_string().contains(&format!("node-bad-{s}")), "a refused image is not saved");
    }

    /// agent-run-journal 2.1 (REQ-ARJ-001): the journal setting is off by default with 30 days of retention, any member reads it,
    /// only an administrator changes it, and a retention outside 1..365 is refused.
    #[tokio::test]
    async fn the_journal_setting_is_read_by_members_and_changed_by_an_administrator() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Journal Setting", common::OrgSlug::new(format!("journal_set_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-j", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-j", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-j").await;
        let developer = authenticated_as(&pool, "dev-j").await;
        let stranger = authenticated_as(&pool, "stranger-j").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/agent-run-journal", org.as_uuid());

        let (status, current) = get_json_as(&app, Some(&developer), &uri).await;
        assert_eq!((status, current), (StatusCode::OK, serde_json::json!({"enabled": false, "retention_days": 30})));
        assert_eq!(get_json_as(&app, Some(&stranger), &uri).await.0, StatusCode::FORBIDDEN);

        assert_eq!(put_json_as(&app, Some(&developer), &uri, serde_json::json!({"enabled": true, "retention_days": 7})).await.0, StatusCode::FORBIDDEN);
        assert_eq!(get_json_as(&app, Some(&admin), &uri).await.1["enabled"], false, "a refused write changes nothing");
        for days in [0, 366] {
            assert_eq!(put_json_as(&app, Some(&admin), &uri, serde_json::json!({"enabled": true, "retention_days": days})).await.0, StatusCode::BAD_REQUEST, "{days} days");
        }
        let (status, saved) = put_json_as(&app, Some(&admin), &uri, serde_json::json!({"enabled": true, "retention_days": 7})).await;
        assert_eq!((status, saved), (StatusCode::OK, serde_json::json!({"enabled": true, "retention_days": 7})));
        assert_eq!(get_json_as(&app, Some(&developer), &uri).await.1, serde_json::json!({"enabled": true, "retention_days": 7}));
    }

    /// A dynamic parameter is self-describing (name, description, type, default, bounds), any member
    /// reads the registry, only an administrator changes a value, and the next reservation reader sees
    /// the new value without a restart.
    #[tokio::test]
    async fn dynamic_parameters_are_described_and_changed_by_an_administrator() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Dynamic Parameters", common::OrgSlug::new(format!("dynamic_params_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-dp", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-dp", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-dp").await;
        let developer = authenticated_as(&pool, "dev-dp").await;
        let stranger = authenticated_as(&pool, "stranger-dp").await;
        let app = build_app(state);
        let list_uri = format!("/orgs/{}/dynamic-parameters", org.as_uuid());
        let key = "validation.concurrent.operator_max_active";

        let (status, listed) = get_json_as(&app, Some(&developer), &list_uri).await;
        assert_eq!(status, StatusCode::OK);
        let operator = listed.as_array().unwrap().iter().find(|view| view["key"] == key).expect("the parameter is registered");
        assert_eq!((operator["kind"].as_str(), operator["default_value"].as_i64(), operator["minimum"].as_i64(), operator["maximum"].as_i64()), (Some("integer"), Some(1), Some(1), Some(8)));
        assert!(!operator["display_name"].as_str().unwrap_or_default().is_empty(), "a person can recognise it by name");
        assert!(!operator["description"].as_str().unwrap_or_default().is_empty(), "and by description");
        assert_eq!(get_json_as(&app, Some(&stranger), &list_uri).await.0, StatusCode::FORBIDDEN);

        let uri = format!("/orgs/{}/dynamic-parameters/{key}", org.as_uuid());
        assert_eq!(put_json_as(&app, Some(&developer), &uri, serde_json::json!({"value": 4})).await.0, StatusCode::FORBIDDEN);
        for bad in [serde_json::json!({"value": 9}), serde_json::json!({"value": "four"}), serde_json::json!({"value": 0})] {
            assert_eq!(put_json_as(&app, Some(&admin), &uri, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad} is outside the definition");
        }
        let (status, saved) = put_json_as(&app, Some(&admin), &uri, serde_json::json!({"value": 4})).await;
        assert_eq!((status, saved["value"].as_i64()), (StatusCode::OK, Some(4)));
        let listed = get_json_as(&app, Some(&developer), &list_uri).await.1;
        assert_eq!(listed.as_array().unwrap().iter().find(|view| view["key"] == key).unwrap()["value"].as_i64(), Some(4));
        assert_eq!(agentgw::validation_concurrency_limit(&pool, false).await, 4, "the reservation reader sees the changed value");
    }
