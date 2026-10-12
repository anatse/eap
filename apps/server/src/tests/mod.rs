    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use base64::Engine as _;
    use common::RepoId;
    use std::time::Duration;
    use tower::ServiceExt;
    use uuid::Uuid;

    mod support;
    pub(crate) use support::*;
    mod agent_runs_tests;
    mod checks_review_tests;
    mod events_attribution_tests;
    mod explore_search_tests;
    mod mcp_tools_tests;
    mod proposals_tests;
    mod access_tests;
    mod agent_tasks_tests;
    mod code_intelligence_tests;
    mod conversations_tests;
    mod product_process_tests;
    mod routes_tests;

    /// A managed worker clones the branch the repository's HEAD names: `GET /repos/{id}` says which, and the list does not
    /// (it would cost a read per repository).
    #[tokio::test]
    async fn a_repository_reports_the_branch_its_head_names_and_the_list_does_not() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);

        let (status, repository) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}")).await;

        assert_eq!(status, StatusCode::OK, "{repository}");
        let head = fixture.git_backend.resolve_head(fixture.repo_id).await.unwrap().expect("the seeded repository has a HEAD");
        assert_eq!(repository["default_branch"], head, "{repository}");
        assert!(repository["path"].as_str().is_some_and(|path| !path.is_empty()));
        let (_, listed) = get_json_as(&fixture.app, Some(&human), "/repos").await;
        assert!(listed.as_array().into_iter().flatten().all(|r| r.get("default_branch").is_none()), "the list does not read each HEAD");
    }

    /// The address a worker clones is the one git resolves: the organization path comes first, nested organizations
    /// included. `path` alone is the repository's name and gets "repository not found" (live stand 2026-10-01).
    #[tokio::test]
    async fn a_repository_reports_the_address_git_resolves_with_its_organization() {
        let fixture = proposal_fixture(false).await;
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let root = fixture.state.metadata.get_repository(fixture.repo_id).await.unwrap().org_id.expect("the fixture repository is in an organization");
        let suffix = Uuid::new_v4().simple().to_string();
        let child = common::OrgId::generate();
        let child_org = fixture.state.organizations.create_organization(child, Some(common::OrgId::new(root)), "Nested", common::OrgSlug::new(format!("nested_{suffix}")).unwrap()).await.unwrap();
        let nested = create_repo_in_org(&fixture.state, child, &format!("svc-{suffix}")).await;
        let nested_address = format!("{}/svc-{suffix}", child_org.path.replace('.', "/"));
        assert_eq!(nested_address.matches('/').count(), 2, "the fixture really is two organizations deep: {nested_address}");

        let (status, repository) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{}", nested.as_uuid())).await;

        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(repository["clone_path"], nested_address.as_str(), "{repository}");
        assert_eq!(fixture.state.metadata.resolve_org_qualified_path(repository["clone_path"].as_str().unwrap()).await.unwrap(), nested, "the reported address is one git resolves");
        assert_ne!(repository["clone_path"], repository["path"], "the repository's own name is not its address");
        let (_, listed) = get_json_as(&fixture.app, Some(&human), "/repos").await;
        assert!(listed.as_array().into_iter().flatten().all(|r| r.get("clone_path").is_none()), "the list does not compute each address");
    }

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
        let profile = make("profile", slug("prof"), serde_json::json!({"display_name": "w", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).await;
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
        let busy_profile = make("profile", slug("prof2"), serde_json::json!({"display_name": "w", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).await;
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
        catalog(metadata::CatalogKind::Profile, format!("prof-{s}"), serde_json::json!({"display_name": "P", "purpose": "p", "ready": false, "capabilities": [], "isolation": "standard", "image": format!("img-{s}"), "image": format!("img-{s}"), "advisor_deployment": format!("adv-dep-{s}"), "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).await;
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

    /// agent-images-and-run-journal 2.5 (REQ-ARJ-004): an entry older than its organization's term is removed with its BODY in the object
    /// store, not only its index row; switching the setting off removes nothing by itself; "Delete journals" removes every entry of the
    /// organization -- bodies and rows -- leaves the runs, leaves another organization's journals, and is for a person who administers.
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
        assert_eq!(keys(run).await.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [3, 4], "the rows of the expired entries are gone");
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
        let stranger_token = auth::pat::create(&pool, "somebody-else", "stranger", None).await.unwrap().token;
        let stranger = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{stranger_token}")));
        let delete = |auth: String, org: Uuid| {
            let app = mine.app.clone();
            async move { delete_as(&app, Some(&auth), &uri(org)).await }
        };
        assert_eq!(delete(stranger, org).await.0, StatusCode::FORBIDDEN, "someone who does not administer the organization");
        assert_eq!(keys(run).await.len(), 1, "a refused request deletes nothing");
        let (status, deleted) = delete(human.clone(), org).await;
        assert_eq!((status, deleted["deleted"].as_u64()), (StatusCode::OK, Some(1)), "{deleted}");
        assert!(keys(run).await.is_empty());
        assert_eq!(held(all_keys).await, Vec::<i32>::new(), "no body of the organization is left");
        let other_keys = keys(other_run).await;
        assert_eq!(other_keys.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(), [2, 3, 4], "another organization's journal is not touched");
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
            let mut body = serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60});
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
        make(metadata::CatalogKind::Profile, format!("prof-{s}"), serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": format!("img-{s}"), "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).await;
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
            make("profile", &profile_slug, serde_json::json!({"display_name": "Explore worker", "purpose": "Answer questions from the repository", "ready": true, "capabilities": ["explore", "read-only", "mvp"], "isolation": "standard", "image": image, "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "4Gi", "deadline_seconds": 900})),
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
        let request = || DispatchRequest {
            repo_id: "repo".into(),
            organization_id: None,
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
        state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, &existing, &serde_json::json!({"display_name": "P", "purpose": "p", "ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60}), "test").await.unwrap();
        let catalog = state.model_catalog.clone();
        let app = build_app(state);
        let import_uri = format!("/orgs/{}/model-catalog/import", org.as_uuid());
        let profile = |id: &str| serde_json::json!({"id": id, "version": 1, "ready": true, "capabilities": ["mvp"], "allowed_tools": [], "isolation": "standard", "image_digest": "localhost/registry/worker@sha256:aaa", "service_account": "managed-agent-worker", "cpu_limit": "2", "memory_limit": "8Gi", "deadline_seconds": 1800});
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
        budget_body["token_limit"] = serde_json::json!(1);
        let (status, lowered) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{budget_id}"), serde_json::json!({"expected_version":1,"body":budget_body})).await;
        assert_eq!(status, StatusCode::OK, "{lowered}");
        let (status, denied) = post_json_as(&app, Some(&admin), &budget_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "the verification result reports an admission denial: {denied}");
        assert!(denied["checks"].as_array().unwrap().iter().any(|check| check["name"] == "token_budget" && check["ok"] == false), "{denied}");
        assert_eq!(chat_hits.load(Ordering::SeqCst), chat_calls_before_denial, "an exhausted diagnostic budget denies before the billable chat request");
        budget_body["enabled"] = serde_json::json!(true);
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
        make("profile", format!("prop-p-{s}"), serde_json::json!({"display_name": "Propose worker", "purpose": "Write OpenSpec proposals", "ready": true, "capabilities": ["propose"], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).await;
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
        bind_and_invalidate(&state, org, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "assigner").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let (repo_mine, repo_theirs) = (RepoId::generate(), RepoId::generate());
        for (repo, owner) in [(repo_mine, org), (repo_theirs, other)] {
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(format!("asg-{}", Uuid::new_v4().simple())).unwrap(), Some(owner.as_uuid()), "/tmp/unused").await.unwrap();
        }
        let image = seed_image(&state.model_catalog, org.as_uuid()).await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (explore_profile, coding_profile) = (format!("explore-p-{s}"), format!("coding-p-{s}"));
        let profile = |cap: &str| serde_json::json!({"display_name": format!("{cap} worker"), "purpose": format!("Run {cap} tasks"), "ready": true, "capabilities": [cap], "isolation": "standard", "image": image, "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60});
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

        // No assignments: the catalog is open (development mode).
        let catalog = feed().await;
        assert!(catalog.assignments.is_empty());
        assert!(dispatch(&catalog, ProfileRole::Explore, "explore", repo_mine).is_ok());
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
        let app = build_app(state);
        let owner = authenticated_as(&pool, "usage-agent").await;
        let mcp_pat = auth::pat::create(&pool, "usage-agent", "usage MCP test", None).await.unwrap();
        let owner_mcp = format!("Bearer {}", mcp_pat.token);
        let other = authenticated_as(&pool, "other-agent").await;
        let path = format!("/repos/{}/agent-runs/{run_id}/usage", repo_id.as_uuid());
        let body = serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":0, "output_tokens":15});
        let (status, first) = post_json_as(&app, Some(&owner), &path, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "owner reports a managed model request: {first}");
        assert_eq!(first["deployment_catalog_entity_id"], deployment_id.to_string());
        assert_eq!(first["is_unknown"], false, "known zero input is valid usage");
        let (status, repeated) = post_json_as(&app, Some(&owner), &path, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(repeated["id"], first["id"]);
        assert_eq!(repeated["created"], false);
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":1, "output_tokens":15})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-2", "origin":"propose", "input_tokens":12})).await;
        assert_eq!(status, StatusCode::CREATED);
        let partial_unknown: bool = sqlx::query_scalar("SELECT is_unknown FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'req-2'")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert!(partial_unknown, "partial usage is retained as unknown, not zero");
        let session_id = mcp_initialize(&app).await;
        let mcp_report = mcp_call_tool(&app, &session_id, Some(&owner_mcp), "record_agent_run_usage", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": run_id, "request_key": "req-3", "origin": "coding_edit",
            "input_tokens": 2, "output_tokens": 3
        })).await;
        assert!(mcp_report["result"]["structuredContent"].is_object(), "MCP usage tool reports a durable ledger event: {mcp_report}");
        assert_eq!(mcp_report["result"]["structuredContent"]["created"], true);
        let (status, _) = post_json_as(&app, Some(&other), &path, serde_json::json!({"request_key":"req-4", "origin":"propose", "input_tokens":1, "output_tokens":1})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "another subject cannot report against this run");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 3, "same-key retries and refusals do not create additional ledger events");
    }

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
        let owner = authenticated_as(&pool, "admission-agent").await;
        let second_owner = authenticated_as(&pool, "admission-agent-two").await;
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
        // The refusal names when the budget may be re-estimated, from the window (ACI 5.1): a timestamp, not a guess.
        let refused = if first_status == StatusCode::TOO_MANY_REQUESTS { first_body.clone() } else { second_body.clone() };
        assert!(refused["retry_at"].as_str().is_some_and(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok()), "{refused}");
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
                "request_key":winner_key, "origin":"explore", "input_tokens":5, "output_tokens":10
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
            serde_json::json!({"request_key":unknown_key,"origin":"explore","input_tokens":20}),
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
        state.agent_runs.record_deployment_usage(metadata::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment.id, repo_id: repo, agent_run_id: run_id, subject: subject.into(),
            request_key: "retry-known".into(), origin: "propose".into(), input_tokens: Some(300), output_tokens: Some(200),
        }).await.unwrap();
        let window = state.agent_runs.deployment_usage_window(deployment.id, 3600).await.unwrap();
        let recorded_at = window.events[0].server_recorded_at;

        // Refused: 300 input + 500 output cap = 800 does not fit into the 500 that remain.
        let refused = state.agent_runs.admit_deployment_usage_request(metadata::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment.id, repo_id: repo, agent_run_id: run_id, subject: subject.into(),
            request_key: "retry-refused".into(), origin: "propose".into(), estimated_input_tokens: 300, max_output_tokens: Some(500),
        }, Some(1000), Some(3600)).await.unwrap();
        assert!(refused.is_none(), "the 800-token reservation must be refused while 500 is used");
        let retry_at = crate::model_catalog::admission_retry_at(&state, deployment.id, 1000, 3600, 500, 800).await.unwrap();
        assert_eq!(
            retry_at,
            Some(recorded_at + chrono::Duration::seconds(3600)),
            "retry only when the refused 800-token reservation fits, i.e. when the known response leaves the window"
        );

        // Oversized: 600 input + 500 output cap = 1100 is larger than the whole limit of 1000.
        let oversized = crate::model_catalog::admission_retry_at(&state, deployment.id, 1000, 3600, 500, 1100).await.unwrap();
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
        let (status, admitted) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs/{run_id}/model-requests/admit", repo_id.as_uuid()), serde_json::json!({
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
        let report = |run_id, repo_id, key: &str, subject: &str, input_tokens, output_tokens| metadata::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment.id, repo_id, agent_run_id: run_id, subject: subject.into(),
            request_key: key.into(), origin: "propose".into(), input_tokens, output_tokens,
        };
        state.agent_runs.record_deployment_usage(report(run_one, repo_one, "budget-1", "budget-agent-one", Some(12), Some(18))).await.unwrap();
        state.agent_runs.record_deployment_usage(report(run_two, repo_two, "budget-2", "budget-agent-two", Some(20), Some(10))).await.unwrap();
        let diagnostic_key = "verify-budget-event";
        assert!(state.agent_runs.admit_diagnostic_usage_request(metadata::NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment.id, operation_id: Uuid::new_v4(), request_key: diagnostic_key.into(),
            origin: "model_verification".into(), reserved_tokens: 20,
        }, Some(100), Some(3600)).await.unwrap());
        state.agent_runs.record_diagnostic_usage(deployment.id, diagnostic_key, Some(3), Some(2)).await.unwrap();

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

        state.agent_runs.record_deployment_usage(report(run_one, repo_one, "budget-unknown", "budget-agent-one", Some(1), None)).await.unwrap();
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
            let app = app.clone();
            async move {
                let request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/model-credential", repo.as_uuid())).header("authorization", auth).header("content-type", "application/json").body(Body::from(serde_json::json!({"deployment_id": dep, "deployment_version": 1}).to_string())).unwrap();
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
            "deployment_id": format!("dep-held-{s}"), "deployment_version": 1,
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
        let app = build_app(state);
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
        let read = |bytes: &[u8]| {
            let catalog = DispatchCatalog::from_json(bytes).expect("the controller's own parser must accept the feed");
            catalog.deployments.into_iter().find(|d| d.id == dep_slug).expect("the deployment is in the feed")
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

    #[tokio::test]
    async fn list_orgs_returns_only_root_orgs_the_caller_can_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let readable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(readable_org, None, "Readable Org", common::OrgSlug::new(format!("readable_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, readable_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        let unreadable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org, None, "Other Org", common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();

        // A child of the readable org, even though alice can read it via
        // inheritance -- `list_orgs` is roots only, a child surfaces
        // through `GET /orgs/{id}/descendants` instead.
        let child_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(child_org, Some(readable_org), "Child Org", common::OrgSlug::new(format!("child_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        // `authz_test_state` shares a real database across every test in
        // this binary (see `test_support::ephemeral_db_pool`'s own doc),
        // and tests run concurrently by default -- other tests' own root
        // orgs (including ones also bound to "alice", the standard
        // fixture subject used throughout this file) are real, expected
        // noise in this response, so assertions below check membership,
        // never an exact count.
        let (status, body) = get_json_as(&app, Some(&alice), "/orgs").await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let orgs = body.as_array().unwrap();
        let ids: Vec<String> = orgs.iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
        assert!(ids.contains(&readable_org.as_uuid().to_string()), "alice must see the root org she can read, got {body}");
        assert!(!ids.contains(&unreadable_org.as_uuid().to_string()), "alice must not see a root org she cannot read, got {body}");
        assert!(!ids.contains(&child_org.as_uuid().to_string()), "list_orgs must only return roots, never a readable root's own child, got {body}");

        let (unauth_status, _) = get_json_as(&app, None, "/orgs").await;
        assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);
    }

    /// NF-8 (`tasks/new_features_plan.md`): `GET /orgs`'s two real gaps —
    /// roots-only (a sub-org alice is only `admin` on, never a root, was
    /// otherwise undiscoverable) and `Read`-only filtering (the org
    /// dropdown a repo-creation UI needs has to filter by `admin`, since
    /// `POST /repos` requires `admin` on the chosen org). Named exactly
    /// as the plan's own acceptance test: returns a sub-org the caller
    /// can create in, and omits one they can only read.
    #[tokio::test]
    async fn listing_orgs_for_admin_returns_a_sub_org_the_caller_can_create_in_and_omits_one_they_can_only_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let root = common::OrgId::generate();
        state
            .organizations
            .create_organization(root, None, "Root", common::OrgSlug::new(format!("nf8_root_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        // A sub-org alice can create repos in (Maintainer -> admin) --
        // `flat=true` must surface it even though it isn't a root, and
        // `action=admin` must keep it (not just Read-filter it away).
        let admin_sub_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(admin_sub_org, Some(root), "Admin Sub Org", common::OrgSlug::new(format!("nf8_adminsub_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, admin_sub_org, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        // A sub-org alice can only read -- must appear under the default
        // action=read, but be excluded once action=admin is requested,
        // exactly the 403-on-submit trap a naive dropdown would hit.
        let read_only_sub_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(read_only_sub_org, Some(root), "Read Only Sub Org", common::OrgSlug::new(format!("nf8_readsub_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, read_only_sub_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), "/orgs?action=admin&flat=true").await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let ids: Vec<String> = body.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
        assert!(ids.contains(&admin_sub_org.as_uuid().to_string()), "flat=true&action=admin must surface a sub-org the caller can create repos in, got {body}");
        assert!(
            !ids.contains(&read_only_sub_org.as_uuid().to_string()),
            "action=admin must omit a sub-org the caller can only read -- the exact naive-dropdown 403-on-submit trap, got {body}"
        );

        // The same call with the default action=read must include the
        // read-only sub-org too -- action really filters, it isn't
        // silently ignored.
        let (status, read_body) = get_json_as(&app, Some(&alice), "/orgs?flat=true").await;
        assert_eq!(status, StatusCode::OK);
        let read_ids: Vec<String> = read_body.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
        assert!(read_ids.contains(&read_only_sub_org.as_uuid().to_string()), "the default action=read must still include a merely-readable org, got {read_body}");

        let (bad_status, _) = get_json_as(&app, Some(&alice), "/orgs?action=nonsense").await;
        assert_eq!(bad_status, StatusCode::BAD_REQUEST, "an unrecognized action must be a real 400, not silently ignored or defaulted");
    }

    /// **The headline UI-1a test.** Real directory content, browsed
    /// through the real REST routes: root listing (ref omitted, so it
    /// must resolve the real default branch via `resolve_head`), a
    /// nested directory, a text blob's real content, binary detection,
    /// a 404 for a missing path, and the 401 gate.
    #[tokio::test]
    async fn get_tree_and_get_blob_return_real_repository_content() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("browsetest-{}", Uuid::new_v4().simple())).await;

        // Real content, seeded over git's own local transport -- the
        // read side (this task's own subject) never depends on how the
        // content got there.
        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("README.md"), b"# hello\n").unwrap();
        std::fs::create_dir_all(work.path().join("src")).unwrap();
        std::fs::write(work.path().join("src").join("main.rs"), b"fn main() {}\n").unwrap();
        std::fs::write(work.path().join("logo.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(work.path().join("pic.png"), [0x89, 0x50, 0x4e, 0x47]).unwrap();
        // A real bug, found live against a user-reported repo: an
        // uncompressed, ASCII-only PDF has no NUL byte and decodes as
        // valid UTF-8, so the old NUL-byte/UTF-8-validity heuristic alone
        // called it text -- the preview registry never saw it, and the
        // browser rendered raw PDF syntax as plain text.
        std::fs::write(work.path().join("notes.pdf"), b"%PDF-1.4\n1 0 obj<< >>endobj\n%%EOF\n").unwrap();

        // A real submodule is stored in the parent tree as mode 160000,
        // not as a blob. The browse route must expose it as a pinned
        // submodule entry instead of sending it to the blob reader.
        let dependency = tempfile::tempdir().unwrap();
        let d = dependency.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], d).await;
        run_git(&["config", "user.email", "test@example.com"], d).await;
        run_git(&["config", "user.name", "Test"], d).await;
        std::fs::write(dependency.path().join("lib.txt"), b"dependency\n").unwrap();
        run_git(&["add", "lib.txt"], d).await;
        run_git(&["commit", "-m", "dependency"], d).await;
        let pinned_submodule_sha = rev_parse(dependency.path().to_str().unwrap(), "HEAD").await;
        run_git(&["-c", "protocol.file.allow=always", "submodule", "add", d, "vendor/dependency"], w).await;
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        // Root tree, `ref` omitted entirely -- must resolve the real
        // default branch, not error or return an empty list.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let names: Vec<String> = body.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"README.md".to_string()) && names.contains(&"src".to_string()) && names.contains(&"logo.bin".to_string()), "got {names:?}");
        let vendor = body.as_array().unwrap().iter().find(|e| e["name"] == "vendor").expect("the real submodule parent directory must be listed");
        assert_eq!(vendor["is_dir"], true);
        assert_eq!(vendor["is_submodule"], false);

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree?ref=main&path=vendor")).await;
        assert_eq!(status, StatusCode::OK, "a real submodule directory must browse without a 500: {body}");
        let submodule = body.as_array().unwrap().iter().find(|e| e["name"] == "dependency").expect("the pinned submodule must be listed");
        assert_eq!(submodule["is_dir"], false);
        assert_eq!(submodule["is_submodule"], true);
        assert_eq!(submodule["oid"], pinned_submodule_sha, "the API must expose the exact pinned submodule commit");

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=vendor/dependency")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a gitlink must not become a generic blob-read 500: {body}");
        assert!(body.as_str().unwrap_or_default().contains("submodule pinned at"), "the direct blob response should explain the gitlink: {body}");

        // A nested directory, explicit ref=main.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree?ref=main&path=src")).await;
        assert_eq!(status, StatusCode::OK);
        let entries = body.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "main.rs");
        assert_eq!(entries[0]["is_dir"], false);

        // A text blob's real content.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=README.md")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], "# hello\n");
        assert_eq!(body["is_binary"], false);
        assert_eq!(body["size"], 8);

        // A binary blob: no content field, is_binary true.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=logo.bin")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["is_binary"], true);
        assert!(body.get("content").is_none(), "a binary blob must not ship a content field, got {body}");

        // A real, NUL-free, valid-UTF-8 PDF -- content-sniffing alone
        // would call this text; the extension must force `is_binary`.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=notes.pdf")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["is_binary"], true, "an uncompressed, ASCII-only .pdf must still classify as binary, got {body}");
        assert!(body.get("content").is_none(), "a binary blob must not ship a content field, got {body}");

        // A path that doesn't exist -> 404, not an error.
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=nope.txt")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/tree")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // UI-20: `/blob/raw` returns byte-exact content with a real,
        // extension-derived `Content-Type` -- the primitive the frontend's
        // image/PDF/Office preview registry (and a plain download link)
        // both build on.
        let (status, content_type, bytes) = get_raw_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob/raw?ref=main&path=README.md")).await;
        assert_eq!(status, StatusCode::OK);
        // `.md` isn't in this route's curated preview mime table (it's
        // served by the JSON `/blob` route's own syntax-highlighted path
        // instead) -- the honest generic fallback, not a guess.
        assert_eq!(content_type.as_deref(), Some("application/octet-stream"));
        assert_eq!(bytes, b"# hello\n", "raw bytes must round-trip exactly, never base64 or otherwise transformed");

        let (status, content_type, _) = get_raw_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob/raw?ref=main&path=logo.bin")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type.as_deref(), Some("application/octet-stream"));

        let (status, content_type, bytes) = get_raw_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob/raw?ref=main&path=pic.png")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type.as_deref(), Some("image/png"), "a real, extension-derived Content-Type -- what the frontend's <img> preview relies on");
        assert_eq!(bytes, vec![0x89, 0x50, 0x4e, 0x47]);

        // Unauthenticated -> 401, exactly the same gate as `/blob`.
        let (status, _, _) = get_raw_as(&app, None, &format!("/repos/{repo_id}/blob/raw?ref=main&path=README.md")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "blob/raw must be Action::Read-gated exactly like blob");
    }

    /// NF-36: an org-scoped repository's browse routes stay 401 for an
    /// anonymous caller while `private` (the default), and start
    /// succeeding the instant it's flipped `public` through the real
    /// `PATCH /repos/{id}` route -- no restart, no cache staleness,
    /// mirroring `flipping_a_repository_to_private_denies_the_very_next_read`'s
    /// own synchronous-invalidation proof at the `crates/auth` layer, now
    /// proven through the real REST routes an anonymous caller actually
    /// hits.
    #[tokio::test]
    async fn anonymous_browse_of_tree_and_blob_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let (org_id, bare_repo_path, repo_address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&repo_address).await.unwrap();

        let app = build_app(state.clone());
        let alice = authenticated_as(&pool, "alice").await;

        // Still `private` (the column's own default) -- anonymous is 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/tree?ref=main")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a private repo's tree must stay closed to an anonymous caller");
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/blob?ref=main&path=seed.txt")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a private repo's blob must stay closed to an anonymous caller");

        // Real `PATCH /repos/{id}`, as an org owner -- the real, only way
        // an operator actually flips this in production.
        let (status, _) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({ "visibility": "public" })).await;
        assert_eq!(status, StatusCode::OK, "an org owner must be able to set visibility to public");

        // The very next anonymous request succeeds -- no restart, no
        // cache staleness.
        let (status, body) = get_json_as(&app, None, &format!("/repos/{repo_id}/tree?ref=main")).await;
        assert_eq!(status, StatusCode::OK, "a public repo's tree must be readable anonymously, got {body}");
        let names: Vec<String> = body.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"seed.txt".to_string()), "got {names:?}");

        let (status, body) = get_json_as(&app, None, &format!("/repos/{repo_id}/blob?ref=main&path=seed.txt")).await;
        assert_eq!(status, StatusCode::OK, "a public repo's blob must be readable anonymously, got {body}");
        assert_eq!(body["content"], "seed\n");

        // Write still requires real authentication and standing --
        // `public` is a read-visibility switch, nothing more. Proven at
        // the route an anonymous caller could otherwise reach: setting
        // visibility itself (Admin) must still be refused anonymously.
        let (status, _) = patch_json_as(&app, None, &format!("/repos/{repo_id}"), serde_json::json!({ "visibility": "private" })).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "an anonymous caller must never be able to change visibility, even on a public repo");
    }

    /// A real bug, found 2026-08-14 via the actual UI hitting it against a
    /// real repo created (via `POST /repos`) but never pushed to: with
    /// `ref` omitted, `resolve_ref` fell back to `resolve_head`, which
    /// reported `Some("main")` for a repo whose `main` branch didn't
    /// actually exist yet (gix's own `Head::referent_name()` names an
    /// unborn HEAD's *target*, not just a real branch's) -- so the route
    /// went on to search for a `"main"` ref that could never be found and
    /// failed with a confusing `400: "main" is not a known ref or a valid
    /// oid` instead of a clean 404. Fixed in `crates/git`'s own
    /// `resolve_head` (now checks `Head::is_unborn()`); this is the
    /// HTTP-level proof the fix actually closes the loop end to end.
    #[tokio::test]
    async fn get_tree_on_a_freshly_created_repo_with_no_commits_returns_a_clean_404_not_a_400() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &format!("emptytest-{}", Uuid::new_v4().simple())).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "an empty repo's tree (ref omitted) must 404 cleanly, not 400 -- body: {body}");

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "same fix, same route shape, for commit history -- body: {body}");
    }

    #[tokio::test]
    async fn get_commits_paginates_a_real_history_newest_first() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("historytest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        for i in 0..5 {
            std::fs::write(work.path().join("f.txt"), format!("v{i}\n")).unwrap();
            run_git(&["add", "f.txt"], w).await;
            run_git(&["commit", "-m", &format!("commit {i}")], w).await;
            run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        }

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        // Page one, ref omitted (must resolve the real default branch),
        // limit smaller than total history.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits?limit=3")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let commits = body["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 3);
        let messages: Vec<&str> = commits.iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
        assert_eq!(messages, vec!["commit 4", "commit 3", "commit 2"], "must be newest-first");
        let next_cursor = body["next_cursor"].as_str().expect("a 5-commit history paged at 3 must have a next_cursor");

        // Page two, resuming from the cursor -- no gap, no overlap.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits?cursor={next_cursor}&limit=3")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let commits = body["commits"].as_array().unwrap();
        let messages: Vec<&str> = commits.iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
        assert_eq!(messages, vec!["commit 1", "commit 0"]);
        assert!(body["next_cursor"].is_null(), "the walk reached a root commit -- there is no further page");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commits")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// UI-2d: a single commit's own real diff, over the same `diff_tree`
    /// primitive UI-4a's `/merge-requests/{mr_id}/diff` already uses,
    /// exposed for a single sha instead of a two-tip range this time.
    #[tokio::test]
    async fn get_commit_diff_returns_the_real_change_against_the_first_parent() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("commitdifftest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let root_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "main"]).current_dir(w).output().await.unwrap().stdout)
            .unwrap()
            .trim()
            .to_string();

        std::fs::write(work.path().join("f.txt"), "one\nTWO CHANGED\nthree\n").unwrap();
        std::fs::write(work.path().join("new.txt"), "brand new\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "second commit\n\nA real multi-line body, not just the subject."], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let second_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "main"]).current_dir(w).output().await.unwrap().stdout)
            .unwrap()
            .trim()
            .to_string();

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{second_sha}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{diff}");
        assert_eq!(diff["oid"], second_sha);
        assert_eq!(diff["parent_oid"], root_sha);
        let files = diff["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths.len(), 2, "exactly f.txt (modified) and new.txt (added): {paths:?}");
        assert!(paths.contains(&"f.txt"));
        assert!(paths.contains(&"new.txt"));
        // "Наброски" idea #3: the full commit message, body included --
        // previously this response carried only the diff, never the
        // message at all.
        assert_eq!(
            diff["commit"]["message"], "second commit\n\nA real multi-line body, not just the subject.\n",
            "the diff response must carry the commit's own full message, not just its subject: {diff}"
        );

        // A root commit is diffed against Git's canonical empty tree, so its
        // first tracked file is a normal added-file change.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{root_sha}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["parent_oid"], git::EMPTY_TREE_OID);
        assert_eq!(body["files"].as_array().unwrap().len(), 1);
        assert_eq!(body["files"][0]["path"], "f.txt");
        assert_eq!(body["files"][0]["kind"], "added");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commits/{second_sha}/diff")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Live stand 2026-10-07: a merge-base-free two-way diff of live tips showed an MR as having
    /// removed/added lines from a commit the target branch received independently after the source
    /// branch forked, even though the source branch never touched that file. `get_mr_commits` never
    /// had this bug (ancestry exclusion, not a tree diff); `get_mr_diff` and CODEOWNERS routing did.
    #[tokio::test]
    async fn an_mr_diff_excludes_a_commit_the_target_received_independently_after_the_fork() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrdiffmergebasetest-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("shared.txt"), "one
").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare, "main"], w).await;

        // The feature branch forks here and only ever touches its own file.
        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("feature.txt"), "feature content
").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "add feature.txt"], w).await;
        run_git(&["push", bare, "feature"], w).await;

        // main moves on independently, unrelated to the feature branch, before the MR is even read.
        run_git(&["checkout", "main"], w).await;
        std::fs::write(work.path().join("shared.txt"), "one
TWO (unrelated to feature)
").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "unrelated change on main after the fork"], w).await;
        run_git(&["push", bare, "main"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;
        let (status, mr) = post_json_as(
            &app, Some(&alice), &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "add feature.txt" }),
        ).await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();

        let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{diff}");
        let paths: Vec<&str> = diff["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert!(paths.contains(&"feature.txt"), "the MR's own change must be in its diff: {paths:?}");
        assert!(
            !paths.contains(&"shared.txt"),
            "a file only the target changed independently after the fork must not appear as part of this MR's diff: {paths:?}"
        );

        let (status, codeowners) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/codeowners")).await;
        assert_eq!(status, StatusCode::OK, "{codeowners}");
        let routed_paths: Vec<&str> = codeowners["routed"].as_object().unwrap().keys().map(String::as_str).collect();
        assert!(!routed_paths.contains(&"shared.txt"), "CODEOWNERS routing must not see a path this MR never touched: {routed_paths:?}");
    }

    /// REQ-OPS-010, bounded-diff-budget task 2.3: the real request shape
    /// the change's own `design.md` investigation traced a 13.3 GB dogfood
    /// RSS growth to -- an MR whose diff adds a large file used to
    /// materialize every line of it for one `GET .../diff` call. Proves
    /// the bound applies end to end (REST) with a real over-budget file,
    /// not just at the `crates/git` unit level task 2.1 already covers,
    /// and that REST and MCP agree on `truncated` for the same diff --
    /// this task's own named trap.
    #[tokio::test]
    async fn get_mr_diff_over_budget_is_truncated_and_mcp_get_diff_agrees() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrdiffbudgettest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("small.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-b", "feature"], w).await;
        // One 16-byte line repeated past DiffBudget::DEFAULT_MAX_CONTENT_BYTES
        // (4 MiB) -- big enough that this file alone must be truncated.
        let line = "0123456789abcde\n";
        let big_content = line.repeat(6 * 1024 * 1024 / line.len());
        std::fs::write(work.path().join("big.txt"), &big_content).unwrap();
        std::fs::write(work.path().join("small.txt"), "one\nTWO CHANGED\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "add a large file"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "add a large file" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();

        let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{diff}");
        assert_eq!(diff["truncated"], true, "an MR diff over budget must say so at the top level: {diff}");
        let files = diff["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths.len(), 2, "the changed-path list must stay complete regardless of the budget: {paths:?}");
        assert!(paths.contains(&"big.txt") && paths.contains(&"small.txt"));
        let big = files.iter().find(|f| f["path"] == "big.txt").unwrap();
        assert_eq!(big["truncated"], true, "the over-budget file must be marked truncated: {big}");
        assert_eq!(big["hunks"].as_array().unwrap().len(), 0, "an over-budget file's content must not be materialized: {big}");
        let small = files.iter().find(|f| f["path"] == "small.txt").unwrap();
        assert_eq!(small["truncated"], false, "a file that fit the budget must not be marked truncated: {small}");
        assert!(!small["hunks"].as_array().unwrap().is_empty(), "a file that fit the budget must carry its real hunks: {small}");

        // Same diff, over MCP -- this task's own named trap is REST
        // truncating while the MCP tool keeps returning everything.
        // (MCP wants a Bearer JWT/PAT, not the Basic-auth git credential
        // `authenticated_as` mints for the REST calls above.)
        let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "alice", "mr-diff-mcp", None).await.unwrap().token);
        let session_id = mcp_initialize(&app).await;
        let mcp_diff = mcp_call_tool(&app, &session_id, Some(&alice_mcp), "get_diff", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id })).await;
        let mcp_result = &mcp_diff["result"]["structuredContent"];
        assert_eq!(mcp_result["truncated"], true, "MCP get_diff must agree with REST that this diff was truncated: {mcp_diff}");
        let mcp_files = mcp_result["files"].as_array().unwrap();
        let mcp_big = mcp_files.iter().find(|f| f["path"] == "big.txt").unwrap();
        assert_eq!(mcp_big["truncated"], true, "{mcp_diff}");
        assert_eq!(mcp_big["hunks"].as_array().unwrap().len(), 0, "MCP must not materialize over-budget content either: {mcp_diff}");
    }

    /// `review-work-items` task 2.2 (REQ-CR-007/008): after the source
    /// branch moves on, `GET .../merge-requests/{id}/comments` places each
    /// diff-anchored comment in the *current* diff. A line that survived
    /// (as context) is `moved` to its new number; a line the later push
    /// rewrote is `outdated` -- never silently treated as resolved -- and
    /// the stored anchor is untouched.
    #[tokio::test]
    async fn mr_comments_report_a_moved_and_an_outdated_position_after_the_source_branch_moves_on() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrremaptest-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), "l1\nl2\nl3\nl4\nl5\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare, "main"], w).await;
        let base_sha = rev_parse(w, "main").await;

        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("f.txt"), "l1\nL2\nl3\nl4\nl5\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "edit line 2"], w).await;
        run_git(&["push", bare, "feature"], w).await;
        let head_sha = rev_parse(w, "feature").await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;
        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "edit" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();

        let anchored = |line: i32, body: &str| {
            serde_json::json!({ "body": body, "file_path": "f.txt", "line": line, "diff_base_sha": base_sha, "diff_head_sha": head_sha, "side": "new" })
        };
        let (status, rewritten) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments"), anchored(2, "on the edited line")).await;
        assert_eq!(status, StatusCode::CREATED, "{rewritten}");
        let (status, kept) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments"), anchored(5, "on an untouched line")).await;
        assert_eq!(status, StatusCode::CREATED, "{kept}");

        // Same tip: nothing has moved yet.
        let (status, before) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments")).await;
        assert_eq!(status, StatusCode::OK, "{before}");
        assert!(before.as_array().unwrap().iter().all(|c| c["position"]["state"] == "same"), "{before}");

        // A later push: a new first line shifts everything down, and line 2 is rewritten again.
        std::fs::write(work.path().join("f.txt"), "l0\nl1\nLL2\nl3\nl4\nl5\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "shift and rewrite"], w).await;
        run_git(&["push", bare, "feature"], w).await;

        let (status, after) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments")).await;
        assert_eq!(status, StatusCode::OK, "{after}");
        let find = |id: &serde_json::Value| after.as_array().unwrap().iter().find(|c| c["id"] == *id).unwrap().clone();
        let rewritten_after = find(&rewritten["id"]);
        let kept_after = find(&kept["id"]);
        assert_eq!(rewritten_after["position"]["state"], "outdated", "a rewritten line must be outdated, not resolved: {rewritten_after}");
        assert_eq!(rewritten_after["line"], 2, "the stored anchor must not move: {rewritten_after}");
        assert_eq!(kept_after["position"]["state"], "moved", "{kept_after}");
        assert_eq!(kept_after["position"]["line"], 6, "{kept_after}");
        assert_eq!(kept_after["line"], 5, "the stored anchor must not move: {kept_after}");
    }

    /// `review-work-items` task 2.2 follow-up (design.md R1, bounded tree
    /// loading): the MR comments listing inlines at most 20 replies per
    /// root and tells the client the true total; the rest is reachable
    /// through the paginated replies endpoint, with nothing lost or repeated.
    #[tokio::test]
    async fn mr_comments_cap_inlined_replies_per_root_and_the_replies_endpoint_pages_the_rest() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrrepliescap-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), "one\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare, "main"], w).await;
        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("f.txt"), "two\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "edit"], w).await;
        run_git(&["push", bare, "feature"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;
        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "edit" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();
        let comments_uri = format!("/repos/{repo_id}/merge-requests/{mr_id}/comments");

        let (status, root) = post_json_as(&app, Some(&alice), &comments_uri, serde_json::json!({ "body": "root" })).await;
        assert_eq!(status, StatusCode::CREATED, "{root}");
        let root_id = root["id"].as_str().unwrap().to_string();
        for n in 0..22 {
            let (status, reply) = post_json_as(&app, Some(&alice), &comments_uri, serde_json::json!({ "body": format!("reply {n}"), "parent_id": root_id })).await;
            assert_eq!(status, StatusCode::CREATED, "{reply}");
        }

        let (status, listed) = get_json_as(&app, Some(&alice), &comments_uri).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let listed = listed.as_array().unwrap();
        assert_eq!(listed.len(), 21, "the root plus at most 20 inlined replies");
        let listed_root = listed.iter().find(|c| c["id"] == root_id.as_str()).unwrap();
        assert_eq!(listed_root["reply_count"], 22, "the root must report the true total: {listed_root}");
        let inlined: Vec<&serde_json::Value> = listed.iter().filter(|c| c["root_id"] == root_id.as_str()).collect();
        assert_eq!(inlined.len(), 20);
        assert_eq!(inlined[0]["body"], "reply 0", "the oldest replies are the ones inlined");

        let last_inlined_at = inlined[19]["created_at"].as_str().unwrap();
        let (status, page) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/comments/{root_id}/replies?after={}", last_inlined_at.replace('+', "%2B"))).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let rest: Vec<&str> = page["replies"].as_array().unwrap().iter().map(|r| r["body"].as_str().unwrap()).collect();
        assert_eq!(rest, vec!["reply 20", "reply 21"], "the remaining replies, nothing repeated: {page}");
        assert_eq!(page["total"], 22);
    }

    /// Follow-up to bounded-diff-budget task 2.3 (found live, filed as
    /// `e47a90a0`): `get_workspace_context`'s own per-repository diff was
    /// left calling `DiffBudget::unlimited()` when 2.3 bounded
    /// `get_mr_diff`/MCP `get_diff` -- the same materialize-every-hunk risk,
    /// just reached through a coordinated workspace instead of a single MR.
    /// No prior test exercised this tool at all (a real, pre-existing gap:
    /// building the full System/spec-change/workspace provisioning chain
    /// through its own MCP tools needs `system_id`, which task `848d42e0`
    /// already found agents can't self-serve), so this builds the minimal
    /// real FK chain directly via SQL -- the same technique
    /// `crates/agentgw`'s own `agent_workspace_merge_request_tests::fixture`
    /// already uses for the identical reason -- rather than skipping proof
    /// altogether.
    #[tokio::test]
    async fn get_workspace_context_over_budget_is_truncated_at_top_level_and_per_file() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("workspace-budget-test-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("small.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let baseline_sha = rev_parse(w, "HEAD").await;

        run_git(&["checkout", "-b", "agent/workspace/demo-change/demo-workspace"], w).await;
        let line = "0123456789abcde\n";
        let big_content = line.repeat(6 * 1024 * 1024 / line.len());
        std::fs::write(work.path().join("big.txt"), &big_content).unwrap();
        std::fs::write(work.path().join("small.txt"), "one\nTWO CHANGED\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "add a large file"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "agent/workspace/demo-change/demo-workspace"], w).await;

        // Minimal real FK chain: a System, its SPEC repository (so
        // `authorize_system_tool`'s Read fallback resolves), a spec_change,
        // a repository_change scoping the test repo into it, and a
        // workspace with one real branch pointing at the commit above.
        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id).bind(format!("system-{system_id}")).bind(system_id.simple().to_string()).execute(&pool).await.unwrap();
        let spec_repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(spec_repo_id).bind(format!("spec-{spec_repo_id}")).bind(format!("/tmp/{spec_repo_id}")).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO system_repository (system_id, repo_id, role) VALUES ($1, $2, 'SPEC')")
            .bind(system_id).bind(spec_repo_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')")
            .bind(spec_repo_id).bind(system_id).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'demo-change', 'deadbeef')")
            .bind(spec_change_id).bind(system_id).bind(spec_repo_id).execute(&pool).await.unwrap();
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'READY')")
            .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let workspace_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by) VALUES ($1, $2, $3, 'demo-workspace', 'agent/workspace', 'READY', 'test')")
            .bind(workspace_id).bind(system_id).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, baseline_sha, status) VALUES ($1, $2, $3, 'agent/workspace/demo-change/demo-workspace', $4, 'CREATED')")
            .bind(workspace_id).bind(repository_change_id).bind(repo_id.as_uuid()).bind(&baseline_sha).execute(&pool).await.unwrap();

        let app = build_app(state);
        let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "alice", "workspace-context-budget-test", None).await.unwrap().token);
        let session_id = mcp_initialize(&app).await;
        let context = mcp_call_tool(&app, &session_id, Some(&alice_mcp), "get_workspace_context", serde_json::json!({ "workspace_id": workspace_id })).await;
        let result = &context["result"]["structuredContent"];
        let repositories = result["repositories"].as_array().unwrap_or_else(|| panic!("expected a readable repository in the workspace: {context}"));
        assert_eq!(repositories.len(), 1, "{context}");
        let repo = &repositories[0];
        assert_eq!(repo["truncated"], true, "a workspace repository whose diff exceeds the budget must say so at the top level: {repo}");
        let files = repo["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths.len(), 2, "the changed-path list must stay complete regardless of the budget: {paths:?}");
        let big = files.iter().find(|f| f["path"] == "big.txt").unwrap();
        assert_eq!(big["truncated"], true, "{big}");
        assert_eq!(big["hunks"].as_array().unwrap().len(), 0, "an over-budget file's content must not be materialized over MCP either: {big}");
        let small = files.iter().find(|f| f["path"] == "small.txt").unwrap();
        assert_eq!(small["truncated"], false, "{small}");
        assert!(!small["hunks"].as_array().unwrap().is_empty(), "a file that fit the budget must still carry its real hunks: {small}");
    }

    /// bounded-diff-budget task 2.4 (REQ-OPS-011). `get_codeowners_for_mr`
    /// switched from `diff_tree` to `diff_tree_paths` in task 2.2; this is
    /// the real, MR-shaped proof that routing didn't change as a result --
    /// an independent reference computed here calls the *old* code path
    /// (`diff_tree(unlimited)` reduced to paths) and must agree exactly
    /// with the real endpoint's response. The task's own named trap is a
    /// coincidental match on a tiny MR that would mask a real divergence,
    /// so this MR spans every rule in the fixture `CODEOWNERS` (including
    /// one matching a file past `DiffBudget::DEFAULT_MAX_CONTENT_BYTES`,
    /// to also confirm routing is genuinely budget-independent, not just
    /// coincidentally unaffected on small content) plus one unmatched
    /// path.
    #[tokio::test]
    async fn get_codeowners_for_mr_matches_the_old_full_diff_tree_computation_on_a_real_mr() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("codeownersbudgettest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(
            work.path().join("CODEOWNERS"),
            "*.rs @rust-owner\ndocs/* @docs-owner\nbig.txt @big-owner\n",
        )
        .unwrap();
        std::fs::write(work.path().join("lib.rs"), "fn base() {}\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("lib.rs"), "fn base() { /* changed */ }\n").unwrap();
        std::fs::create_dir_all(work.path().join("docs")).unwrap();
        std::fs::write(work.path().join("docs/guide.md"), "# Guide\n").unwrap();
        let line = "0123456789abcde\n";
        std::fs::write(work.path().join("big.txt"), line.repeat(6 * 1024 * 1024 / line.len())).unwrap();
        std::fs::write(work.path().join("unowned.txt"), "no rule covers this\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "touch every owner plus an unowned file"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;

        let app = build_app(state.clone());
        let alice = authenticated_as(&pool, "alice").await;

        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "touch every owner" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();
        let target_tip = common::Oid::new(rev_parse(w, "main").await).unwrap();
        run_git(&["checkout", "feature"], w).await;
        let source_tip = common::Oid::new(rev_parse(w, "feature").await).unwrap();

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/codeowners")).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Independent reference: the *old* path -- full diff_tree, reduced
        // to paths -- through the exact same codeowners::route/required_reviewers
        // this endpoint calls.
        let old_diff = state.git_backend.diff_tree(repo_id, target_tip.clone(), source_tip, git::DiffBudget::unlimited()).await.unwrap();
        let reference_paths: Vec<String> = old_diff.files.into_iter().map(|f| f.path).collect();
        let codeowners_content = state.git_backend.read_blob_at_path(repo_id, target_tip, "CODEOWNERS").await.unwrap().unwrap();
        let rules = codeowners::parse(&String::from_utf8(codeowners_content).unwrap());
        let reference_routed = codeowners::route(&rules, &reference_paths);
        let reference_required: std::collections::BTreeSet<String> = codeowners::required_reviewers(&rules, &reference_paths).into_iter().collect();

        let actual_required: std::collections::BTreeSet<String> = body["required_reviewers"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(actual_required, reference_required, "required_reviewers must match the old full-diff_tree computation exactly: {body}");
        assert_eq!(actual_required, std::collections::BTreeSet::from(["@rust-owner".to_string(), "@docs-owner".to_string(), "@big-owner".to_string()]), "sanity: every rule in the fixture must actually be exercised, got {body}");

        let actual_routed = body["routed"].as_object().unwrap();
        assert_eq!(actual_routed.len(), reference_routed.len(), "routed must cover the same set of paths as the old computation: {body}");
        for (path, reference_owners) in &reference_routed {
            let actual_owners: Vec<&str> = actual_routed.get(path).unwrap_or_else(|| panic!("routed must cover {path}, got {body}")).as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(actual_owners, reference_owners.as_slice(), "owners for {path} must match the old computation: {body}");
        }
        assert!(!actual_routed.contains_key("unowned.txt"), "a path no rule covers must stay absent, same as before: {body}");
    }

    #[tokio::test]
    async fn get_refs_lists_real_branches_and_tags() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("refstest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        run_git(&["tag", "v1.0.0"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "v1.0.0"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/refs")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let names: Vec<String> = body.as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"refs/heads/main".to_string()), "got {names:?}");
        assert!(names.contains(&"refs/tags/v1.0.0".to_string()), "got {names:?}");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/refs")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Backlog item 10 (tasks/impove_05_09.md): the branch/commit network
    /// graph endpoint must (1) merge diverging branches into one walk
    /// rather than only showing whichever branch `ref`/HEAD would resolve
    /// to, (2) attach ref labels (branch, default branch, tag) to the
    /// exact commits they point at, and (3) report `truncated` honestly
    /// when `limit` cuts the walk short.
    #[tokio::test]
    async fn get_commit_graph_merges_branches_and_labels_refs() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("graphtest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), b"c1\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;
        run_git(&["tag", "v1.0.0"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "v1.0.0"], w).await;

        std::fs::write(work.path().join("f.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2 on main"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        run_git(&["checkout", "-b", "feature", &c1], w).await;
        std::fs::write(work.path().join("f.txt"), b"c3\n").unwrap();
        run_git(&["commit", "-am", "c3 on feature"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;
        let c3 = rev_parse(w, "feature").await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commit-graph")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let commits = body["commits"].as_array().unwrap();
        let oids: Vec<&str> = commits.iter().map(|c| c["oid"].as_str().unwrap()).collect();
        assert_eq!(oids.len(), 3, "c1 (shared), c2 (main), c3 (feature) -- each real commit exactly once: {oids:?}");
        assert!(oids.contains(&c1.as_str()) && oids.contains(&c2.as_str()) && oids.contains(&c3.as_str()));
        assert_eq!(body["truncated"], false);

        let by_oid = |oid: &str| commits.iter().find(|c| c["oid"] == oid).unwrap();
        let c1_refs: Vec<&str> = by_oid(&c1)["refs"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert!(c1_refs.contains(&"v1.0.0"), "c1 must carry its own tag label: {c1_refs:?}");
        let c1_tag = by_oid(&c1)["refs"].as_array().unwrap().iter().find(|r| r["name"] == "v1.0.0").unwrap();
        assert_eq!(c1_tag["is_tag"], true);
        assert_eq!(c1_tag["is_default"], false, "a tag is never the default branch");

        let c2_refs = by_oid(&c2)["refs"].as_array().unwrap();
        assert_eq!(c2_refs.len(), 1, "c2 (main's tip) must carry exactly the main branch label: {c2_refs:?}");
        assert_eq!(c2_refs[0]["name"], "main");
        assert_eq!(c2_refs[0]["is_tag"], false);
        assert_eq!(c2_refs[0]["is_default"], true, "main is this repo's real default branch");

        let c3_refs = by_oid(&c3)["refs"].as_array().unwrap();
        assert_eq!(c3_refs.len(), 1);
        assert_eq!(c3_refs[0]["name"], "feature");
        assert_eq!(c3_refs[0]["is_default"], false);

        // limit=2 across a merged 3-commit graph must stop at exactly 2 and
        // honestly report that the window was cut short.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commit-graph?limit=2")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        assert_eq!(body["commits"].as_array().unwrap().len(), 2);
        assert_eq!(body["truncated"], true);

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commit-graph")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn get_blame_attributes_real_lines_to_the_real_commits_that_introduced_them() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("blametest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "first line"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        std::fs::write(work.path().join("f.txt"), b"one\ntwo\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "second line"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blame?ref=main&path=f.txt")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let lines = body.as_array().unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["content"], "one");
        assert_eq!(lines[0]["summary"], "first line");
        assert_eq!(lines[1]["content"], "two");
        assert_eq!(lines[1]["summary"], "second line");
        assert_ne!(lines[0]["oid"], lines[1]["oid"], "the two lines were introduced by two different real commits");

        // A path that doesn't exist -> 404, not an error.
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blame?ref=main&path=nope.txt")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/blame?path=f.txt")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Backlog item 8: releases, tags, and artifact attachment
    /// (`releases.rs`). Real git tags, real Postgres `release`/
    /// `release_asset` rows, and — for the asset tests — a real presigned
    /// PUT/GET round trip against the real dev MinIO `build_state` already
    /// wires every test in this file up to (see `blob_store`'s own doc at
    /// its construction site).
    mod release_lifecycle {
        use super::*;

        fn unique(prefix: &str) -> String {
            format!("{prefix}-{}", Uuid::new_v4().simple())
        }

        /// Initializes a *new* bare-repo-backed branch with one commit and
        /// pushes it -- the same shape `merge_request_lifecycle`'s own
        /// helper of the same name uses, duplicated locally since that
        /// one is private to its own module.
        async fn init_branch_with_commit(disk_path: &std::path::Path, branch: &str, file_name: &str, content: &[u8]) -> String {
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", &format!("--initial-branch={branch}")], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join(file_name), content).unwrap();
            run_git(&["add", file_name], dir).await;
            run_git(&["commit", "-m", "init"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), branch], dir).await;
            let output = tokio::process::Command::new("git").args(["rev-parse", branch]).current_dir(dir).output().await.unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        #[tokio::test]
        async fn create_tag_makes_a_real_ref_and_rejects_a_duplicate_name() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("tag-repo")).await;
            let tip = init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (status, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tags"), serde_json::json!({ "name": "v1.0.0", "from": "main" })).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["name"], "refs/tags/v1.0.0");
            assert_eq!(created["target"], tip);

            let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tags"), serde_json::json!({ "name": "v1.0.0", "from": "main" })).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn create_release_creates_the_tag_when_missing_and_freezes_the_target_commit() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            let tip = init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state.clone());

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases"),
                serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First release", "body": "Notes", "prerelease": true }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["tag_name"], "v1.0.0");
            assert_eq!(created["target_commit"], tip);
            assert_eq!(created["title"], "First release");
            assert_eq!(created["draft"], false);
            assert_eq!(created["prerelease"], true);

            // The tag is a real ref now, independent of the release row.
            let refs = state.git_backend.list_refs(repo_id).await.unwrap();
            assert!(refs.iter().any(|r| r.name == "refs/tags/v1.0.0" && r.target.to_string() == tip));
        }

        #[tokio::test]
        async fn create_release_for_an_already_existing_tag_reuses_its_target_and_ignores_the_target_field() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            let tip = init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (status, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tags"), serde_json::json!({ "name": "v1.0.0", "from": "main" })).await;
            assert_eq!(status, StatusCode::CREATED);

            // `target` names a nonexistent branch -- proves it's genuinely
            // ignored once the tag already exists, not just coincidentally
            // resolving to the same commit.
            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases"),
                serde_json::json!({ "tag_name": "v1.0.0", "target": "does-not-exist", "title": "Existing tag release" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["target_commit"], tip);
        }

        #[tokio::test]
        async fn create_release_rejects_a_duplicate_tag_and_empty_title() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (status, _) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, body) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "Second" })).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, body) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v2.0.0", "target": "main", "title": "" })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn list_and_get_release_round_trip_including_its_assets() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, r1) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let (_, r2) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v2.0.0", "target": "main", "title": "Second" })).await;
            let r2_id = r2["id"].as_str().unwrap();

            let (status, list) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases")).await;
            assert_eq!(status, StatusCode::OK);
            let releases = list.as_array().unwrap();
            assert_eq!(releases.len(), 2);
            assert_eq!(releases[0]["id"], r2["id"], "newest first");
            assert_eq!(releases[1]["id"], r1["id"]);

            let (status, detail) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{r2_id}")).await;
            assert_eq!(status, StatusCode::OK, "{detail}");
            assert_eq!(detail["tag_name"], "v2.0.0");
            assert_eq!(detail["assets"].as_array().unwrap().len(), 0);

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{}", Uuid::new_v4())).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn patch_release_only_touches_the_field_given_and_leaves_tag_and_target_fixed() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases"),
                serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "Draft release", "draft": true }),
            )
            .await;
            let release_id = created["id"].as_str().unwrap();

            let (status, updated) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}"), serde_json::json!({ "draft": false })).await;
            assert_eq!(status, StatusCode::OK, "{updated}");
            assert_eq!(updated["draft"], false);
            assert_eq!(updated["title"], "Draft release", "title should be unchanged when not given");
            assert_eq!(updated["tag_name"], "v1.0.0");
            assert_eq!(updated["target_commit"], created["target_commit"]);
        }

        #[tokio::test]
        async fn delete_release_removes_the_row_but_leaves_the_git_tag_ref_intact() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state.clone());

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            let refs = state.git_backend.list_refs(repo_id).await.unwrap();
            assert!(refs.iter().any(|r| r.name == "refs/tags/v1.0.0"), "deleting the release must never delete the real git tag");
        }

        /// The core artifact-attachment proof: a real presigned PUT
        /// against the real dev MinIO, a real `verify` that independently
        /// re-`stat`s the object, and a real presigned-GET redirect for
        /// download -- end to end, no mocks, matching `lfs.rs`'s own
        /// established discipline.
        #[tokio::test]
        async fn asset_upload_verify_and_download_round_trip_over_real_http_and_blob_store() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let content: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
            let (status, asset) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases/{release_id}/assets"),
                serde_json::json!({ "name": "binary.bin", "content_type": "application/octet-stream", "size_bytes": content.len() }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{asset}");
            assert_eq!(asset["uploaded"], false);
            let asset_id = asset["id"].as_str().unwrap();
            let upload_url = asset["upload_url"].as_str().unwrap();

            let put_resp = reqwest::Client::new().put(upload_url).body(content.clone()).send().await.unwrap();
            assert!(put_resp.status().is_success(), "real presigned PUT to MinIO failed: {}", put_resp.status());

            let (status, verified) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert_eq!(verified["status"], "verified");
            assert_eq!(verified["size_bytes"], content.len());
            assert_eq!(verified["uploaded"], true);

            // Idempotent -- verifying again just re-confirms it.
            let (status, verified_again) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(verified_again["status"], "verified");

            let download_req = Request::builder()
                .method("GET")
                .uri(format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/download"))
                .header("Authorization", &alice)
                .body(Body::empty())
                .unwrap();
            let download_resp = app.clone().oneshot(download_req).await.unwrap();
            assert_eq!(download_resp.status(), StatusCode::TEMPORARY_REDIRECT);
            let location = download_resp.headers().get("location").unwrap().to_str().unwrap().to_string();

            let fetched = reqwest::Client::new().get(&location).send().await.unwrap();
            assert!(fetched.status().is_success(), "real presigned GET from MinIO failed: {}", fetched.status());
            let fetched_bytes = fetched.bytes().await.unwrap();
            assert_eq!(fetched_bytes.as_ref(), content.as_slice(), "downloaded bytes must match what was uploaded");
        }

        #[tokio::test]
        async fn verify_asset_reports_a_size_mismatch_for_a_truncated_upload() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (_, asset) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases/{release_id}/assets"),
                serde_json::json!({ "name": "binary.bin", "size_bytes": 4096 }),
            )
            .await;
            let asset_id = asset["id"].as_str().unwrap();
            let upload_url = asset["upload_url"].as_str().unwrap();

            // Uploads fewer bytes than claimed.
            let put_resp = reqwest::Client::new().put(upload_url).body(vec![0u8; 100]).send().await.unwrap();
            assert!(put_resp.status().is_success());

            let (status, verified) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert_eq!(verified["status"], "size_mismatch");
            assert_eq!(verified["expected"], 4096);
            assert_eq!(verified["actual"], 100);
        }

        #[tokio::test]
        async fn verify_asset_reports_not_found_before_anything_is_uploaded() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();
            let (_, asset) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 4096 })).await;
            let asset_id = asset["id"].as_str().unwrap();

            let (status, verified) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert_eq!(verified["status"], "not_found");

            // Never uploaded -- download must 404, not redirect to a
            // presigned URL for an object that was never confirmed real.
            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/download")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn duplicate_asset_name_on_the_same_release_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (status, _) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 1 })).await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, body) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 2 })).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn delete_asset_removes_the_row_and_the_real_underlying_object() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let blob_store = state.blob_store.clone();
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();
            let (_, asset) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 3 })).await;
            let asset_id = asset["id"].as_str().unwrap();
            let upload_url = asset["upload_url"].as_str().unwrap();
            reqwest::Client::new().put(upload_url).body(vec![1u8, 2, 3]).send().await.unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;

            let key = format!("releases/{repo_id}/{release_id}/{asset_id}");
            assert!(blob_store.stat(&key).await.is_ok(), "sanity: the real object must exist before deletion");

            let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}")).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

            assert!(blob_store.stat(&key).await.is_err(), "the real object must be gone from the blob store after deletion");
            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::OK, "the release itself must still exist");
        }

        /// A release/asset from one repo must never be reachable through
        /// another repo's own URL, mirroring `merge_requests::get_owned`'s
        /// own scoping discipline.
        #[tokio::test]
        async fn a_release_is_not_reachable_through_a_different_repos_url() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_a, disk_a) = create_test_repo(&state, &unique("rel-repo-a")).await;
            let (repo_b, disk_b) = create_test_repo(&state, &unique("rel-repo-b")).await;
            init_branch_with_commit(&disk_a, "main", "f.txt", b"one\n").await;
            init_branch_with_commit(&disk_b, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_a}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_b}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }

    /// Backlog item 9: the agent task queue (`agent_tasks.rs`). Real
    /// Postgres, real HTTP -- the REST half of the same `state.agent_tasks`
    /// trait object `crates/agentgw`'s own MCP tools use (see the MCP
    /// tests near `mcp_open_merge_request_tool_...` for that other half).
    mod agent_task_lifecycle {
        use super::*;

        fn unique(prefix: &str) -> String {
            format!("{prefix}-{}", Uuid::new_v4().simple())
        }

        #[tokio::test]
        async fn create_then_get_then_list_round_trip_over_real_http() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/tasks"),
                serde_json::json!({ "title": "Fix the flaky test", "description": "Fails on retry #3", "priority": "high" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["status"], "open");
            assert_eq!(created["priority"], "high");
            assert!(created["claimed_by"].is_null());
            let task_id = created["id"].as_str().unwrap();

            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::OK, "{fetched}");
            assert_eq!(fetched, created);

            let (status, list) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(list.as_array().unwrap().len(), 1);
        }

        #[tokio::test]
        async fn create_rejects_an_empty_title_and_an_unknown_priority() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "" })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "x", "priority": "urgent!!" })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn claim_is_atomic_a_second_claim_gets_a_clean_409() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, claimed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
            assert_eq!(claimed["status"], "in_progress");

            let (status, body) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn release_and_complete_are_restricted_to_the_current_claimant() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;

            let (status, body) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/release"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let (status, body) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/complete"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, completed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/complete"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{completed}");
            assert_eq!(completed["status"], "done");
            assert!(completed["completed_at"].is_string());
        }

        /// A plain task created by hand announces `coding_ready: false`, so
        /// the controller does not start a coding agent for it.
        #[tokio::test]
        async fn a_plain_task_announces_that_it_is_not_coding_ready() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("plain-ready")).await;
            let app = build_app(state);
            let (status, plain) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "plain task" })).await;
            assert_eq!(status, StatusCode::CREATED, "{plain}");
            let payload: serde_json::Value = sqlx::query_scalar("SELECT payload FROM outbox WHERE topic = 'task-status-changed' AND event_key = $1 ORDER BY created_at DESC LIMIT 1")
                .bind(plain["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(payload["coding_ready"], serde_json::json!(false), "{payload}");
        }

        /// task-webhooks 1.5 (REQ-TWH-004): `GET .../tasks` and
        /// `GET .../tasks/{id}` resolve and return the same identifying
        /// OpenSpec linkage `RepoSpecPage.tsx` already shows from the
        /// spec side -- a real database join, not a bare id the frontend
        /// would have no way to label -- and a plain task carries none.
        #[tokio::test]
        async fn list_and_get_resolve_openspec_linkage_for_an_adopted_task_and_omit_it_for_a_plain_one() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("twh-task-link")).await;
            let app = build_app(state);

            let system_id = Uuid::new_v4();
            let spec_change_id = Uuid::new_v4();
            let spec_change_task_id = Uuid::new_v4();
            let repository_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
                .bind(system_id)
                .bind(format!("twh-task-link-system-{system_id}"))
                .bind(format!("twh_task_link_sys_{}", &system_id.simple().to_string()[..16]))
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
                .bind(repo_id.as_uuid())
                .bind(system_id)
                .bind("a".repeat(40))
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'twh-task-link-change', $4)")
                .bind(spec_change_id)
                .bind(system_id)
                .bind(repo_id.as_uuid())
                .bind("a".repeat(40))
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
                 VALUES ($1, $2, 'Delivery', '1.5', 'Show the linkage on the task itself', false, 0)",
            )
            .bind(spec_change_task_id)
            .bind(spec_change_id)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
                .bind(repository_change_id)
                .bind(spec_change_id)
                .bind(repo_id.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
            let adopted_task_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO agent_task (id, repo_id, title, author_subject, spec_change_task_id, repository_change_id) \
                 VALUES ($1, $2, 'adopted task', 'alice', $3, $4)",
            )
            .bind(adopted_task_id)
            .bind(repo_id.as_uuid())
            .bind(spec_change_task_id)
            .bind(repository_change_id)
            .execute(&pool)
            .await
            .unwrap();

            // A plain, ad-hoc task, side by side, to prove it gets no linkage.
            let (status, plain) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "plain task" })).await;
            assert_eq!(status, StatusCode::CREATED, "{plain}");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks")).await;
            assert_eq!(status, StatusCode::OK);
            let tasks = listed.as_array().unwrap();
            let adopted_in_list =
                tasks.iter().find(|t| t["id"] == serde_json::json!(adopted_task_id)).unwrap_or_else(|| panic!("adopted task missing from list: {listed}"));
            assert_eq!(adopted_in_list["openspec"]["change_slug"], serde_json::json!("twh-task-link-change"));
            assert_eq!(adopted_in_list["openspec"]["section"], serde_json::json!("Delivery"));
            assert_eq!(adopted_in_list["openspec"]["number"], serde_json::json!("1.5"));
            let plain_in_list = tasks.iter().find(|t| t["title"] == "plain task").unwrap();
            assert!(plain_in_list.get("openspec").is_none(), "a plain task must not carry a made-up linkage: {plain_in_list}");

            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{adopted_task_id}")).await;
            assert_eq!(status, StatusCode::OK, "{fetched}");
            assert_eq!(fetched["openspec"]["change_slug"], serde_json::json!("twh-task-link-change"));
            assert_eq!(fetched["openspec"]["number"], serde_json::json!("1.5"));
        }

        #[tokio::test]
        async fn a_released_task_can_be_claimed_by_someone_else() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;

            let (status, released) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/release"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{released}");
            assert_eq!(released["status"], "open");

            let (status, claimed) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
        }

        #[tokio::test]
        async fn cancel_has_no_claimant_restriction() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;

            let (status, cancelled) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/cancel"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{cancelled}");
            assert_eq!(cancelled["status"], "cancelled");
        }

        #[tokio::test]
        async fn list_filters_by_status_query_param() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, t1) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Open one" })).await;
            let (_, t2) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Claimed one" })).await;
            let t2_id = t2["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{t2_id}/claim"), serde_json::json!({})).await;

            let (status, open_only) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?status=open")).await;
            assert_eq!(status, StatusCode::OK);
            let open_ids: Vec<&str> = open_only.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
            assert_eq!(open_ids, vec![t1["id"].as_str().unwrap()]);

            let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?status=bogus")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        /// Backlog item 10 (tasks/improve_25-08.md): `?merge_request_id=`
        /// narrows the same repo-scoped list to one MR's own linked tasks
        /// -- what the MR detail page's Tasks tab calls. The MR row itself
        /// is created directly against the trait (bypassing real git
        /// branches, which aren't what this test is about -- same fixture
        /// shape `architecture_conformance_trigger.rs`'s own tests use).
        #[tokio::test]
        async fn list_filters_by_merge_request_id_query_param() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let mr = state.merge_requests.create(Uuid::new_v4(), repo_id, "main", repo_id, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
            let app = build_app(state);

            let (_, linked) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/tasks"),
                serde_json::json!({ "title": "Linked", "merge_request_id": mr.id }),
            )
            .await;
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Unlinked" })).await;

            let (status, filtered) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?merge_request_id={}", mr.id)).await;
            assert_eq!(status, StatusCode::OK, "{filtered}");
            let ids: Vec<&str> = filtered.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
            assert_eq!(ids, vec![linked["id"].as_str().unwrap()], "the unlinked task must not appear: {filtered}");
        }

        #[tokio::test]
        async fn patch_only_touches_the_field_given() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Title", "description": "Desc" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, updated) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}"), serde_json::json!({ "priority": "urgent" })).await;
            assert_eq!(status, StatusCode::OK, "{updated}");
            assert_eq!(updated["priority"], "urgent");
            assert_eq!(updated["title"], "Title", "title should be unchanged when not given");
            assert_eq!(updated["description"], "Desc");
        }

        #[tokio::test]
        async fn delete_removes_the_task() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn a_task_is_not_reachable_through_a_different_repos_url() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_a, _) = create_test_repo(&state, &unique("task-repo-a")).await;
            let (repo_b, _) = create_test_repo(&state, &unique("task-repo-b")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_a}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_b}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }

    /// Phase 9, task 9a-1 (`tasks/phase-9-context.md` D12/D13/D18):
    /// `system_repository`'s REST surface. `metadata::system_repository`'s
    /// own test suite covers the trait/Postgres layer directly (the
    /// D12/D14 constraints, the SPEC uniqueness index); what this module
    /// adds is that the *route* wires D18's authorization split correctly
    /// end to end — real HTTP, real casbin, real Postgres.
    mod system_repositories_tests {
        use super::*;

        // `_`, not `-`: this fixture's own `unique` is used for both repo
        // paths (`[A-Za-z0-9_-]`) and org slugs (`[A-Za-z0-9_]`, no `-`
        // allowed) -- see `common::OrgSlug`'s own doc.
        fn unique(prefix: &str) -> String {
            format!("{prefix}_{}", Uuid::new_v4().simple())
        }

        /// A root org plus a **`kind = SYSTEM`** org node, `owner` bound as
        /// `Owner` directly (bypassing the HTTP auto-grant, which only
        /// fires for `POST /orgs` with no parent -- same reasoning
        /// `create_test_repo_in_new_org`'s own fixtures already accept).
        async fn create_system_org(state: &AppState, owner: &str) -> common::OrgId {
            let suffix = unique("system");
            let id = common::OrgId::generate();
            state
                .organizations
                .create_organization(id, None, "System", common::OrgSlug::new(suffix).unwrap())
                .await
                .expect("failed to create system org fixture");
            state
                .organizations
                .update_project_fields(id, metadata::OrgKind::System, None)
                .await
                .expect("failed to set kind = SYSTEM on the fixture org");
            bind_and_invalidate(state, id, owner, metadata::Role::Owner, metadata::Effect::Allow).await;
            id
        }

        /// A plain (non-SYSTEM) root org, `owner` bound as `Owner` --
        /// `create_system_org`'s sibling for the "repo owned elsewhere in
        /// the tree" half of every D12 test.
        async fn create_plain_org(state: &AppState, owner: &str) -> common::OrgId {
            let suffix = unique("org");
            let id = common::OrgId::generate();
            state
                .organizations
                .create_organization(id, None, "Org", common::OrgSlug::new(suffix).unwrap())
                .await
                .expect("failed to create org fixture");
            bind_and_invalidate(state, id, owner, metadata::Role::Owner, metadata::Effect::Allow).await;
            id
        }

        /// D12's whole point, proven over real HTTP: a repository owned by
        /// a completely different org subtree still joins a System's
        /// composition and is listed there. `alice` is `Owner` of both
        /// trees here only so the `POST` itself (which separately needs
        /// `admin` on the repo, D18) can succeed -- the repository's
        /// *ownership* (`other_org`) is never a descendant of the
        /// System's own node.
        #[tokio::test]
        async fn a_repository_owned_by_a_different_org_subtree_joins_the_system_and_is_listed() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let system_id = create_system_org(&state, "alice").await;
            let other_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, other_org, &unique("far-repo")).await;
            let app = build_app(state);

            let (status, added) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "body: {added}");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK, "body: {listed}");
            let listed = listed.as_array().unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0]["repo_id"], repo_id.as_uuid().to_string(), "a repo owned in an unrelated subtree must still be listed");
            assert_eq!(listed[0]["role"], "IMPLEMENTATION");
        }

        /// D12's other half: one repository, two Systems at once --
        /// something membership derived from the org `ltree` could never
        /// express (a tree node has exactly one parent).
        #[tokio::test]
        async fn one_repository_belongs_to_two_systems_at_once() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let system_a = create_system_org(&state, "alice").await;
            let system_b = create_system_org(&state, "alice").await;
            let owning_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, owning_org, &unique("shared-lib")).await;
            let app = build_app(state);

            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_a}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "SDK" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_b}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "SDK" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            let (_, listed_a) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_a}/system-repositories")).await;
            let (_, listed_b) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_b}/system-repositories")).await;
            assert_eq!(listed_a.as_array().unwrap().len(), 1, "{listed_a}");
            assert_eq!(listed_b.as_array().unwrap().len(), 1, "{listed_b}");
            assert_eq!(listed_a[0]["repo_id"], repo_id.as_uuid().to_string());
            assert_eq!(listed_b[0]["repo_id"], repo_id.as_uuid().to_string(), "the same repository must be listed in both systems it belongs to");
        }

        /// D18's decisive test: `admin` on the System is not enough on its
        /// own. Without the repository's own `admin` check, a System
        /// becomes a way to pull someone else's private repository into
        /// view -- **broken deliberately and watched fail** per
        /// `self-ident.md`: commenting out the repo-admin `enforce` call in
        /// `system_repositories::add_system_repository` turned this 403
        /// into a 201. Restored before committing.
        #[tokio::test]
        async fn adding_a_repository_without_admin_on_it_is_forbidden_even_with_admin_on_the_system() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            // alice: Owner (admin+) on the System, nothing at all on
            // mallory's own repository or org.
            let system_id = create_system_org(&state, "alice").await;
            let mallorys_org = create_plain_org(&state, "mallory").await;
            let mallorys_repo = create_repo_in_org(&state, mallorys_org, &unique("mallorys-secret")).await;
            let app = build_app(state);

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": mallorys_repo.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "admin on the System alone must not be enough to claim someone else's repository: {body}");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(listed.as_array().unwrap().len(), 0, "the forbidden add must not have landed a row");
        }

        /// D18's other half: membership conveys no authority. A caller who
        /// can `Read` the System itself but not one particular member
        /// repository never sees that repository in the listing; a caller
        /// who *can* read it, does. Same System, two callers, two
        /// different results -- **broken deliberately**: removing the
        /// per-item `enforce` loop in `list_system_repositories` (returning
        /// every member unconditionally) turns bob's empty list into a
        /// full one, restored before committing.
        #[tokio::test]
        async fn a_caller_who_cannot_read_a_member_repository_never_sees_it_while_one_who_can_does() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let bob = authenticated_as(&pool, "bob").await;
            let carol = authenticated_as(&pool, "carol").await;

            let system_id = create_system_org(&state, "alice").await;
            let owning_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, owning_org, &unique("member-repo")).await;

            // bob: `Read` on the System node itself, nothing at all on the
            // repository or its owning org.
            bind_and_invalidate(&state, system_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;
            // carol: the same `Read` on the System, **plus** `Read` on the
            // member repository's own owning org.
            bind_and_invalidate(&state, system_id, "carol", metadata::Role::Reader, metadata::Effect::Allow).await;
            bind_and_invalidate(&state, owning_org, "carol", metadata::Role::Reader, metadata::Effect::Allow).await;

            let app = build_app(state);
            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, bobs_view) = get_json_as(&app, Some(&bob), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK, "bob can read the System node itself: {bobs_view}");
            assert_eq!(bobs_view.as_array().unwrap().len(), 0, "bob cannot read the member repository, so it must be absent, not merely redacted: {bobs_view}");

            let (status, carols_view) = get_json_as(&app, Some(&carol), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK);
            let carols_view = carols_view.as_array().unwrap();
            assert_eq!(carols_view.len(), 1, "carol can read the member repository too, so it must appear: {carols_view:?}");
            assert_eq!(carols_view[0]["repo_id"], repo_id.as_uuid().to_string());
        }

        /// D14: at most one `SPEC` repository per System -- **broken
        /// deliberately**: temporarily removing the handler's pre-check
        /// (falling through to the bare `add` call) still 500s on the
        /// underlying partial-unique-index violation rather than landing a
        /// second row, but loses the clean 409 this test actually pins;
        /// restored before committing.
        #[tokio::test]
        async fn a_second_spec_repository_in_one_system_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let system_id = create_system_org(&state, "alice").await;
            let org = create_plain_org(&state, "alice").await;
            let spec_repo_1 = create_repo_in_org(&state, org, &unique("spec-1")).await;
            let spec_repo_2 = create_repo_in_org(&state, org, &unique("spec-2")).await;
            let app = build_app(state);

            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": spec_repo_1.as_uuid(), "role": "SPEC" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": spec_repo_2.as_uuid(), "role": "SPEC" }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "a second SPEC repository on the same system must be rejected: {body}");

            let (_, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(listed.as_array().unwrap().len(), 1, "the rejected second SPEC add must not have landed a row");
        }

        /// Every route 400s if `{id}` doesn't name a `kind = SYSTEM` org
        /// node -- enforced in the handler (`system_repositories::
        /// authorize_system`), not a database trigger, per this task's own
        /// explicit instruction.
        #[tokio::test]
        async fn a_non_system_org_node_in_the_path_is_rejected_with_400() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let plain_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, plain_org, &unique("some-repo")).await;
            let app = build_app(state);

            let (status, body) = get_json_as(&app, Some(&alice), &format!("/orgs/{plain_org}/system-repositories")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{plain_org}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let (status, body) = delete_as(&app, Some(&alice), &format!("/orgs/{plain_org}/system-repositories/{repo_id}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        /// registry-auth-followups 4.1 (FU-D4, REQ-ARI-008): the run that resumes a checkpoint carries the profile of the run it continues, as that run
        /// pinned it (id and version), so the credentials of the registry of the profile's image can be issued to it like to any run. A run that had
        /// no profile (made before the catalog of images) resumes as before, with none.
        #[tokio::test]
        async fn a_resumed_run_carries_the_profile_its_parent_pinned() {
            let repo_root = tempfile::tempdir().unwrap();
            let mut state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "resume-profile-alice").await;
            let blob_root = tempfile::tempdir().unwrap();
            state.blob_store = Arc::new(storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::Fs { root: blob_root.path().to_string_lossy().to_string() }).unwrap());
            let org_id = create_plain_org(&state, "resume-profile-alice").await;
            let repo_id = create_repo_in_org(&state, org_id, &format!("resume-profile-{}", Uuid::new_v4().simple())).await;
            seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
            let source_sha = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|reference| reference.name == "refs/heads/main").expect("a real source commit").target.to_string();
            let repository_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, repo_id, status, kind) VALUES ($1, $2, 'IN_PROGRESS', 'operations')")
                .bind(repository_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
            let app = build_app(state.clone());
            for (label, profile) in [("with a profile", Some(("coder", 3_i32))), ("without a profile", None)] {
                let (task_id, run_id) = (Uuid::new_v4(), Uuid::new_v4());
                sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1, $2, 'resume profile', $3, $4)")
                    .bind(task_id).bind(repo_id.as_uuid()).bind("resume-profile-alice").bind(repository_change_id).execute(&pool).await.unwrap();
                sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, profile_id, profile_version) VALUES ($1, $2, $3, $4, $5, 'human', 'resume-profile-test', $6, $7)")
                    .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(repository_change_id).bind("resume-profile-alice").bind(profile.map(|p| p.0)).bind(profile.map(|p| p.1)).execute(&pool).await.unwrap();
                let (status, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints"), serde_json::json!({ "task_id": task_id, "schema_version": 1, "manifest": { "next": "verify", "task_prompt": "resume this checkpoint", "repository": { "source_sha": source_sha } }, "artifacts": [{ "path": "bin.dat", "content_base64": base64::engine::general_purpose::STANDARD.encode([0, 255, 1]), "required": true }] })).await;
                assert_eq!(status, StatusCode::CREATED, "{label}: {created}");
                let checkpoint_id = created["id"].as_str().unwrap();
                let (status, resumed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
                assert_eq!(status, StatusCode::CREATED, "{label}: {resumed}");
                let child: Uuid = resumed["run_id"].as_str().unwrap().parse().unwrap();
                let (child_profile, child_version): (Option<String>, Option<i32>) = sqlx::query_as("SELECT profile_id, profile_version FROM agent_run WHERE id = $1").bind(child).fetch_one(&pool).await.unwrap();
                assert_eq!((child_profile.as_deref(), child_version), (profile.map(|p| p.0), profile.map(|p| p.1)), "the resumed run {label} carries what its parent pinned");
                assert_eq!((resumed["profile_id"].as_str(), resumed["profile_version"].as_i64()), (profile.map(|p| p.0), profile.map(|p| i64::from(p.1))), "and the answer says so, for the controller");
            }
        }

        #[tokio::test]
        async fn checkpoint_http_route_enforces_real_acl_and_rejects_traversal() {
            let repo_root = tempfile::tempdir().unwrap();
            let mut state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "checkpoint-alice").await;
            let bob = authenticated_as(&pool, "checkpoint-bob").await;
            let blob_root = tempfile::tempdir().unwrap();
            state.blob_store = Arc::new(storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::Fs { root: blob_root.path().to_string_lossy().to_string() }).unwrap());
            let org_id = create_plain_org(&state, "checkpoint-alice").await;
            let repo_id = create_repo_in_org(&state, org_id, &format!("checkpoint-{}", Uuid::new_v4().simple())).await;
            seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
            let source_sha = state
                .git_backend
                .list_refs(repo_id)
                .await
                .unwrap()
                .into_iter()
                .find(|reference| reference.name == "refs/heads/main")
                .expect("checkpoint fixture needs a real source commit")
                .target
                .to_string();
            let task_id = Uuid::new_v4();
            let run_id = Uuid::new_v4();
            let repository_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, repo_id, status, kind) VALUES ($1, $2, 'IN_PROGRESS', 'operations')")
                .bind(repository_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1, $2, 'checkpoint HTTP', $3, $4)")
                .bind(task_id).bind(repo_id.as_uuid()).bind("checkpoint-alice").bind(repository_change_id).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness) VALUES ($1, $2, $3, $4, $5, 'human', 'checkpoint-test')")
                .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(repository_change_id).bind("checkpoint-alice").execute(&pool).await.unwrap();
            let app = build_app(state.clone());
            let (status, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints"), serde_json::json!({ "task_id": task_id, "schema_version": 1, "manifest": { "next": "verify", "task_prompt": "resume this checkpoint", "repository": { "source_sha": source_sha } }, "artifacts": [{ "path": "bin.dat", "content_base64": base64::engine::general_purpose::STANDARD.encode([0, 255, 1]), "required": true }] })).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["artifacts"][0]["integrity"], "verified");
            let checkpoint_id = created["id"].as_str().unwrap();
            let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}")).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "a subject without repository read ACL must not read checkpoints");
            let (status, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints"), serde_json::json!({ "task_id": task_id, "schema_version": 1, "manifest": {}, "artifacts": [{ "path": "../escape", "content_base64": "YQ==" }] })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "checkpoint traversal must be rejected before publication");

            let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "checkpoint-alice", "checkpoint-mcp", None).await.unwrap().token);
            let bob_mcp = format!("Bearer {}", auth::pat::create(&pool, "checkpoint-bob", "checkpoint-mcp", None).await.unwrap().token);
            let session = mcp_initialize(&app).await;
            let created_mcp = mcp_call_tool(&app, &session, Some(&alice_mcp), "create_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "task_id": task_id, "schema_version": 1, "manifest": { "next": "mcp-verify" }, "artifacts": [{ "path": "mcp.bin", "content_base64": "AP8B" }] })).await;
            assert!(created_mcp["result"]["structuredContent"]["id"].is_string(), "MCP checkpoint creation must succeed: {created_mcp}");
            let mcp_checkpoint_id = created_mcp["result"]["structuredContent"]["id"].as_str().unwrap();
            let denied_mcp = mcp_call_tool(&app, &session, Some(&bob_mcp), "get_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "checkpoint_id": mcp_checkpoint_id })).await;
            assert!(denied_mcp["result"]["isError"] == true || denied_mcp["error"].is_object(), "MCP must reject checkpoint reads without repository ACL: {denied_mcp}");

            let (status, resumed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CREATED, "checkpoint resume must atomically create a new run: {resumed}");
            assert_eq!(resumed["parent_run_id"], run_id.to_string());
            assert_eq!(resumed["repository_change_id"], repository_change_id.to_string());
            assert_eq!(resumed["task_prompt"], "resume this checkpoint");
            let continuation_pack_id = resumed["context_pack_id"].as_str().expect("continuation must receive a context pack");
            let continuation_run_id = resumed["run_id"].as_str().expect("continuation must return the new run id");
            let (status, continuation_pack) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{continuation_run_id}/context-pack")).await;
            assert_eq!(status, StatusCode::OK, "continuation context pack must be readable: {continuation_pack}");
            assert_eq!(continuation_pack["id"].as_str(), Some(continuation_pack_id));
            assert_eq!(continuation_pack["manifest"]["kind"], "continuation");
            let serialized_pack = continuation_pack.to_string();
            assert!(serialized_pack.len() <= 32 * 1024, "continuation context pack must stay bounded");
            assert!(!serialized_pack.contains("grant_token") && !serialized_pack.contains("token_hash"), "continuation context pack must not contain credentials");
            let restored_branch = resumed["workspace"]["branch"].as_str().expect("resume must return the new workspace branch");
            let restored_commit = resumed["workspace"]["commit_sha"].as_str().expect("resume must return the restored commit");
            let restored_refs = state.git_backend.list_refs(repo_id).await.unwrap();
            assert_eq!(restored_refs.iter().find(|reference| reference.name == format!("refs/heads/{restored_branch}" )).map(|reference| reference.target.to_string()).as_deref(), Some(restored_commit), "resume must publish the restored branch atomically after claiming the task");
            let restored_bytes = state.git_backend.read_blob_at_path(repo_id, common::Oid::new(restored_commit.to_string()).unwrap(), "bin.dat").await.unwrap();
            assert_eq!(restored_bytes, Some(vec![0, 255, 1]), "the continuation workspace must contain the checkpoint artifact");
            let continuation_grant = resumed["grant_token"].as_str().expect("continuation must receive a new grant");
            let continuation_read = mcp_call_tool(&app, &session, Some(&format!("Bearer {continuation_grant}")), "get_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "checkpoint_id": checkpoint_id })).await;
            assert!(continuation_read["result"]["structuredContent"]["artifacts"].is_array(), "new run must recover its parent checkpoint: {continuation_read}");
            let late_old_grant = auth::pat::create_agent_scoped_for_run(&pool, "checkpoint-alice", "late-old-run", None, auth::pat::AgentScope::default(), run_id).await.unwrap();
            let fenced_write = mcp_call_tool(&app, &session, Some(&format!("Bearer {}", late_old_grant.token)), "create_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "task_id": task_id, "schema_version": 1, "manifest": { "next": "stale" }, "artifacts": [{ "path": "stale.bin", "content_base64": "YQ==" }] })).await;
            assert!(fenced_write["result"]["isError"] == true || fenced_write["error"].is_object(), "a late write from the old fenced epoch must be rejected: {fenced_write}");
            let (status, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "a second continuation must not create a second owner");

            let race_task_id = Uuid::new_v4();
            let race_run_id = Uuid::new_v4();
            sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1, $2, 'checkpoint race', $3, $4)")
                .bind(race_task_id).bind(repo_id.as_uuid()).bind("checkpoint-alice").bind(repository_change_id).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness) VALUES ($1, $2, $3, $4, $5, 'human', 'checkpoint-race')")
                .bind(race_run_id).bind(repo_id.as_uuid()).bind(race_task_id).bind(repository_change_id).bind("checkpoint-alice").execute(&pool).await.unwrap();
            let (status, race_checkpoint) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{race_run_id}/checkpoints"), serde_json::json!({ "task_id": race_task_id, "schema_version": 1, "manifest": { "task_prompt": "resume race checkpoint", "repository": { "source_sha": source_sha } }, "artifacts": [{ "path": "race.bin", "content_base64": "cmFjZQ==" }] })).await;
            assert_eq!(status, StatusCode::CREATED, "race fixture checkpoint must publish: {race_checkpoint}");
            let race_checkpoint_id = race_checkpoint["id"].as_str().unwrap().to_owned();
            let race_url = format!("/repos/{repo_id}/agent-runs/{race_run_id}/checkpoints/{race_checkpoint_id}/resume");
            let (first, second) = tokio::join!(
                post_json_as(&app, Some(&alice), &race_url, serde_json::json!({})),
                post_json_as(&app, Some(&alice), &race_url, serde_json::json!({})),
            );
            let race_statuses = [first.0, second.0];
            assert!(race_statuses.contains(&StatusCode::CREATED), "one concurrent resume must win: {race_statuses:?}");
            assert!(race_statuses.contains(&StatusCode::CONFLICT), "one concurrent resume must lose with conflict: {race_statuses:?}");
            let child_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE parent_run_id = $1")
                .bind(race_run_id).fetch_one(&pool).await.unwrap();
            assert_eq!(child_count, 1, "concurrent resume must create exactly one child run");
        }
    }
