use super::*;

    /// Found live 2026-09-17 (unrelated to the change that surfaced it):
    /// `repos::create_repo`'s own authorization `if let Some(org_id) =
    /// req.org_id && let Err(e) = enforce(...) {...} else if
    /// is_strict_org_scoping() {...}` chain had no branch at all for "an
    /// org_id was supplied and the caller *was* authorized for it" -- that
    /// case fell into the `else if`, which unconditionally rejected with
    /// "org_id is required," discarding a valid, authorized org_id as if
    /// it had never been sent. Invisible to every other test in this
    /// suite because none of them run under strict org scoping (the
    /// authorizer defaults to non-strict, matching `CasbinAuthorizer::new`;
    /// only `AppConfig`'s own production default is strict -- see NF-12).
    /// No prior test exercised `POST /repos` under strict scoping at all.
    #[tokio::test]
    async fn create_repo_with_a_valid_authorized_org_id_succeeds_under_strict_org_scoping() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        state.authorizer.set_strict_org_scoping(true);
        let pool = state.db_pool.clone();
        let app = build_app(state.clone());

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let auth = authenticated_as(&pool, "alice").await;

        let (status, body) = post_json_as(
            &app,
            Some(&auth),
            "/repos",
            serde_json::json!({ "path": format!("repo-{suffix}"), "org_id": org_id.as_uuid() }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "a valid, authorized org_id must not be treated as absent: {body:?}");
        assert_eq!(body["org_id"], serde_json::json!(org_id.as_uuid()));
    }

    /// [`create_repo_with_a_valid_authorized_org_id_succeeds_under_strict_org_scoping`]'s
    /// own negative complement: an *unauthorized* org_id must still be
    /// refused (not silently treated as "absent" either).
    #[tokio::test]
    async fn create_repo_with_an_unauthorized_org_id_is_forbidden_under_strict_org_scoping() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        state.authorizer.set_strict_org_scoping(true);
        let pool = state.db_pool.clone();
        let app = build_app(state.clone());

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .unwrap();
        let auth = authenticated_as(&pool, "mallory").await;

        let (status, _body) = post_json_as(
            &app,
            Some(&auth),
            "/repos",
            serde_json::json!({ "path": format!("repo-{suffix}"), "org_id": org_id.as_uuid() }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// Mints a PAT for `subject` and returns a remote URL carrying it as
    /// Basic-auth credentials, the way a real git client is configured.
    async fn pat_remote_url(pool: &sqlx::PgPool, subject: &str, addr: std::net::SocketAddr, address: &str) -> String {
        let issued = auth::pat::create(pool, subject, "test", None).await.expect("failed to mint a test PAT");
        format!("http://git:{}@{addr}/{address}.git", issued.token)
    }

    async fn try_git_clone(remote_url: &str, target: &std::path::Path) -> bool {
        tokio::process::Command::new("git")
            .arg("-c")
            .arg("credential.helper=")
            .arg("-c")
            .arg("core.askPass=")
            .arg("clone")
            .arg(remote_url)
            .arg(target)
            // NF-36: every prior caller of this helper embeds real (if
            // sometimes deliberately wrong) credentials in `remote_url`,
            // so a 401 was always a definitive rejection, never a reason
            // for git's own credential subsystem to fall back to an
            // interactive terminal prompt. A genuinely credential-less
            // URL against a private repo is real, new territory this
            // helper's callers didn't exercise before NF-36's anonymous
            // tests -- without this, that case hangs forever waiting on
            // stdin instead of failing (found the hard way: a real test
            // run here hung past its own timeout). Disabling the prompt
            // is strictly safer for every existing caller too -- no
            // automated test should ever want a real interactive prompt
            // to silently succeed.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .status()
            .await
            .expect("failed to spawn git clone")
            .success()
    }

    /// **The headline P1-5 test.** A repository that lives inside an org is
    /// clonable by a subject the org grants, and *not* clonable by a
    /// subject holding an equally valid credential and no grant.
    ///
    /// The order matters: the allowed clone runs first and must succeed, so
    /// that the subsequent refusal is demonstrably about authorization and
    /// not about a broken fixture, a bad URL, or an unreachable server.
    /// Before P1-5 both of these succeeded.
    #[tokio::test]
    async fn an_org_scoped_repository_rejects_a_clone_from_a_subject_with_no_binding() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;

        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;

        let pool = state.db_pool.clone();
        let alice_url = pat_remote_url(&pool, "alice", addr, &address).await;
        let mallory_url = pat_remote_url(&pool, "mallory", addr, &address).await;

        tokio::spawn(async move {
            axum::serve(listener, build_app(state)).await.unwrap();
        });

        let dest = tempfile::tempdir().unwrap();
        assert!(
            try_git_clone(&alice_url, &dest.path().join("alice")).await,
            "alice holds a Developer binding on the owning org, so her clone must succeed \
             (if this fails, the refusal below proves nothing)"
        );
        assert!(
            !try_git_clone(&mallory_url, &dest.path().join("mallory")).await,
            "mallory has a valid PAT but no binding anywhere in this org tree — her clone must be REJECTED. \
             This is exactly the Phase-0 posture P1-5 closes: a valid token used to be enough."
        );
    }

    /// The read/write split on the git route, which is what makes `Reader`
    /// a meaningful role rather than a label: the same subject, the same
    /// credential, the same repository — clone succeeds, push is refused —
    /// and then the push succeeds the moment the binding is upgraded to
    /// `Developer`, with nothing else changed.
    ///
    /// The upgrade half is deliberate: without it, a push that fails for
    /// some unrelated reason (hooks, lease, transport) would look exactly
    /// like a successful authorization denial.
    #[tokio::test]
    async fn a_reader_may_clone_an_org_scoped_repository_but_may_not_push_to_it() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;

        bind_and_invalidate(&state, org_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;

        let pool = state.db_pool.clone();
        let bob_url = pat_remote_url(&pool, "bob", addr, &address).await;
        // Captured before `state` moves into the server task below — the
        // upgrade further down needs these to mint another binding and
        // invalidate for it, same as `bind_and_invalidate` does.
        let role_bindings = state.role_bindings.clone();
        let organizations = state.organizations.clone();
        let authorizer = state.authorizer.clone();

        tokio::spawn(async move {
            axum::serve(listener, build_app(state)).await.unwrap();
        });

        let dest = tempfile::tempdir().unwrap();
        let checkout = dest.path().join("bob");
        assert!(try_git_clone(&bob_url, &checkout).await, "a Reader must be able to clone");

        let checkout_dir = checkout.to_str().unwrap();
        run_git(&["config", "user.email", "bob@example.com"], checkout_dir).await;
        run_git(&["config", "user.name", "Bob"], checkout_dir).await;
        std::fs::write(checkout.join("bob.txt"), b"bob was here\n").unwrap();
        run_git(&["add", "bob.txt"], checkout_dir).await;
        run_git(&["commit", "-m", "bob"], checkout_dir).await;

        let push = |dir: String| async move {
            tokio::process::Command::new("git")
                .args(["push", "origin", "main"])
                .current_dir(dir)
                .status()
                .await
                .expect("failed to spawn git push")
                .success()
        };

        assert!(
            !push(checkout_dir.to_string()).await,
            "a Reader must NOT be able to push — `read` and `write` are separate actions on this route"
        );

        // Same subject, same credential, same clone: only the binding
        // changes. If the push still fails now, the refusal above was not
        // about authorization. Invalidate (P1-6) the same way
        // `role_bindings.rs`'s real handler now does after this write —
        // "no cache, no restart" is the property under test, and without
        // this the enforcer would never see the upgrade at all.
        role_bindings
            .create_binding(Uuid::new_v4(), org_id, "bob", metadata::Role::Developer, metadata::Effect::Allow)
            .await
            .unwrap();
        let org_path = organizations.get_organization(org_id).await.unwrap().path;
        authorizer.invalidate(&org_path).await.unwrap();
        assert!(
            push(checkout_dir.to_string()).await,
            "with a Developer binding the very same push must succeed — no cache, no restart"
        );
    }

    /// The REST half of the same gate: `POST /repos` into an org the caller
    /// has no authority over is refused, while the org's own admin may.
    #[tokio::test]
    async fn creating_a_repository_inside_someone_elses_org_is_forbidden() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let org_id = org["id"].as_str().unwrap();

        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            "/repos",
            serde_json::json!({ "path": format!("intruder-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory holds no grant in alice's org");

        let (status, _) = post_json_as(
            &app,
            Some(&alice),
            "/repos",
            serde_json::json!({ "path": format!("legit-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice owns the org she created, so she may create in it");
    }

    /// **P1-8's authorization proof**: forking requires `read` on the
    /// source, evaluated independently of anything about the destination
    /// (`ARCHITECTURE.md` §4.6 — "forking is a grant evaluated on the
    /// network root"). Uses an org-scoped source specifically because an
    /// org-less one would be `AllowedUnscoped` for `read` too, which would
    /// make a "no read access" rejection untestable.
    #[tokio::test]
    async fn forking_a_repository_requires_read_on_the_source() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        let org_id = org["id"].as_str().unwrap();
        let (status, repo) = post_json_as(
            &app,
            Some(&alice),
            "/repos",
            serde_json::json!({ "path": format!("source-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let source_id = repo["id"].as_str().unwrap();

        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            &format!("/repos/{source_id}/fork"),
            serde_json::json!({ "path": format!("mallorys-fork-{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory holds no binding anywhere in the source's org tree");

        // Finding 5 (2026-07-30 review): forking an org-scoped source now
        // requires naming a destination org_id (`forking_an_org_scoped_repository_requires_naming_a_destination_org`
        // covers that gate directly) -- supplied here so this test's own
        // assertion stays isolated to the read-permission question it's
        // actually about.
        let (status, fork) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{source_id}/fork"),
            serde_json::json!({ "path": format!("alices-fork-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice is the source's org's Owner, so she holds read and may fork it");
        assert_eq!(fork["fork_parent_id"], source_id);
    }

    /// `grant` is the narrowest action for a reason: a `Maintainer` runs
    /// the org (creates repos, sub-orgs, renames) but cannot change **who**
    /// may do so, because the power to grant power is the one that lets a
    /// principal escape its own role.
    #[tokio::test]
    async fn a_maintainer_may_administer_an_org_but_may_not_grant_roles_in_it() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mo = authenticated_as(&pool, "mo").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        let org_id = org["id"].as_str().unwrap().to_string();

        // Alice (Owner, auto-granted on creation) makes Mo a Maintainer.
        let (status, binding) = post_json_as(
            &app,
            Some(&alice),
            &format!("/orgs/{org_id}/role-bindings"),
            serde_json::json!({ "subject": "mo", "role": "maintainer" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "the Owner may grant: {binding}");

        // Mo can administer: create a sub-org.
        let (status, _) = post_json_as(
            &app,
            Some(&mo),
            "/orgs",
            serde_json::json!({ "name": "Sub", "slug": format!("sub_{suffix}"), "parent_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "a Maintainer holds `admin`, so sub-orgs are fair game");

        // ...but Mo cannot hand himself, or anyone else, more power.
        let (status, _) = post_json_as(
            &app,
            Some(&mo),
            &format!("/orgs/{org_id}/role-bindings"),
            serde_json::json!({ "subject": "mo", "role": "owner" }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a Maintainer must not be able to escalate itself to Owner");

        // And cannot revoke the Owner's own binding either.
        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{org_id}/role-bindings")).await;
        assert_eq!(status, StatusCode::OK);
        let alice_binding = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["subject"] == "alice")
            .expect("alice's auto-granted Owner binding should be listed");
        let alice_binding_id = alice_binding["id"].as_str().unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/orgs/{org_id}/role-bindings/{alice_binding_id}"))
                    .header("authorization", &mo)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "revoking a binding needs `grant`, not `admin`");
    }

    /// NF-25's own end-to-end HTTP proof: a repo-scoped binding grants
    /// exactly that one repository, to exactly the subject bound, and
    /// revoking it takes effect immediately -- the same "real clone
    /// succeeds, revoke through the UI, identical clone fails immediately"
    /// discipline this codebase already applies everywhere else, adapted
    /// to a role binding instead of a credential. `GET .../tree` on an
    /// otherwise-empty repo 404s ("no commits yet") once auth passes,
    /// rather than 403 -- the distinguishing signal this test actually
    /// checks, since asserting *content* would need a real push too.
    #[tokio::test]
    async fn repo_scoped_role_bindings_grant_and_revoke_access_to_exactly_that_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) =
            post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap();

        let (_, repo_x) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-x-{suffix}"), "org_id": org_id })).await;
        let repo_x_id = repo_x["id"].as_str().unwrap();
        let (_, repo_y) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-y-{suffix}"), "org_id": org_id })).await;
        let repo_y_id = repo_y["id"].as_str().unwrap();

        // Before any repo-scoped grant, bob has no standing on either repo
        // (no org-level binding either).
        let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_x_id}/tree")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Alice, Owner-by-creation on the org, holds `grant` on every repo
        // in it by inheritance -- no separate repo-level grant needed to
        // administer this.
        let (status, binding) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_x_id}/role-bindings"),
            serde_json::json!({ "subject": "bob", "role": "reader" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "body: {binding}");
        let binding_id = binding["id"].as_str().unwrap();

        // Auth now passes -- the empty repo's own real 404 is the proof,
        // not a 403.
        let (status, body) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_x_id}/tree")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "expected auth to pass and a clean 404 for an empty repo, got {body}");

        // Never leaked to the sibling repo in the same org.
        let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_y_id}/tree")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a repo-scoped grant on repo-x must not reach repo-y");

        // Listing (needs only `admin`, which alice also holds by
        // inheritance) shows the real binding.
        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_x_id}/role-bindings")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(listed.as_array().unwrap().iter().any(|b| b["id"] == binding_id && b["subject"] == "bob"));

        // Revoke, then confirm the very next request is denied -- no
        // cache/TTL delay (the route invalidates synchronously).
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/repos/{repo_x_id}/role-bindings/{binding_id}"))
                    .header("authorization", &alice)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_x_id}/tree")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the revoked grant must stop applying immediately");
    }

    /// An org-less repository has no org tree for a repo-scoped binding's
    /// synthetic node to attach under -- a real, named scope limit
    /// (`repo_role_bindings::create_binding`'s own doc), not an oversight.
    #[tokio::test]
    async fn creating_a_repo_scoped_binding_on_an_org_less_repository_is_refused() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let (repo_id, _) = create_test_repo(&state, &format!("orgless-{}", Uuid::new_v4().simple())).await;
        let app = build_app(state);

        let (status, body) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/role-bindings"),
            serde_json::json!({ "subject": "bob", "role": "reader" }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    }

    /// UI-18's own real end-to-end proof: `GET /repos/{id}/permissions`
    /// resolves and correctly labels all three real scopes a binding can
    /// apply from -- a repo-scoped one (NF-25), a direct grant on the
    /// repo's own containing org, and one inherited from further up the
    /// tree -- most-specific-first, exactly the order `org_scope_match`
    /// itself would resolve a real decision in.
    #[tokio::test]
    async fn get_repo_permissions_resolves_repo_org_and_inherited_scopes_most_specific_first() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, acme) =
            post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let acme_id = acme["id"].as_str().unwrap();
        let (_, widgets) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Widgets", "slug": format!("widgets_{suffix}"), "parent_id": acme_id }),
        )
        .await;
        let widgets_id = widgets["id"].as_str().unwrap();

        let (_, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-{suffix}"), "org_id": widgets_id })).await;
        let repo_id = repo["id"].as_str().unwrap();

        // Inherited: a binding at the root ancestor.
        post_json_as(&app, Some(&alice), &format!("/orgs/{acme_id}/role-bindings"), serde_json::json!({ "subject": "carol", "role": "reader" }))
            .await;
        // Direct org: a binding at the repo's own containing org.
        post_json_as(&app, Some(&alice), &format!("/orgs/{widgets_id}/role-bindings"), serde_json::json!({ "subject": "dave", "role": "developer" }))
            .await;
        // Repo-scoped: a binding on the repo's own synthetic node.
        post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/role-bindings"), serde_json::json!({ "subject": "eve", "role": "owner" }))
            .await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/permissions")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let perms = body.as_array().unwrap();

        let find = |subject: &str| perms.iter().find(|p| p["subject"] == subject).unwrap_or_else(|| panic!("expected {subject} among {perms:?}"));
        assert_eq!(find("eve")["scope"], "repo");
        assert_eq!(find("dave")["scope"], "org");
        assert_eq!(find("carol")["scope"], "inherited");
        // alice's own auto-granted Owner binding (from creating acme) is
        // itself an inherited grant from widgets'/the repo's own point of
        // view.
        assert_eq!(find("alice")["scope"], "inherited");

        let scopes: Vec<&str> = perms.iter().map(|p| p["scope"].as_str().unwrap()).collect();
        let repo_idx = scopes.iter().position(|s| *s == "repo").unwrap();
        let org_idx = scopes.iter().position(|s| *s == "org").unwrap();
        let inherited_idx = scopes.iter().position(|s| *s == "inherited").unwrap();
        assert!(repo_idx < org_idx && org_idx < inherited_idx, "expected most-specific-first ordering, got {scopes:?}");
    }

    #[tokio::test]
    async fn repo_agent_run_action_budget_rest_api_inherits_replaces_and_clears_with_read_admin_gates() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let owner = authenticated_as(&pool, "budget-owner").await;
        let reader = authenticated_as(&pool, "budget-reader").await;
        let app = build_app(state);
        let suffix = Uuid::new_v4().simple().to_string();

        let (_, org) = post_json_as(
            &app,
            Some(&owner),
            "/orgs",
            serde_json::json!({"name":"Budget Org", "slug":format!("budget_{suffix}")}),
        )
        .await;
        assert!(org["id"].as_str().is_some(), "{org}");
        let (_, repo) = post_json_as(
            &app,
            Some(&owner),
            "/repos",
            serde_json::json!({"path":format!("budget-{suffix}"), "org_id":org["id"]}),
        )
        .await;
        assert!(repo["id"].as_str().is_some(), "{repo}");
        let uri = format!("/repos/{}/agent-run-action-budget", repo["id"].as_str().unwrap());

        let (status, inherited) = get_json_as(&app, Some(&owner), &uri).await;
        assert_eq!(status, StatusCode::OK, "{inherited}");
        assert_eq!(inherited["low_actions"], serde_json::Value::Null);
        assert_eq!(inherited["effective_low_actions"], 100);
        assert_eq!(inherited["effective_medium_actions"], 50);
        assert_eq!(inherited["effective_high_actions"], 10);
        assert_eq!(inherited["low_source"], "deployment");

        let (status, configured) = put_json_as(
            &app,
            Some(&owner),
            &uri,
            serde_json::json!({"low_actions":0,"medium_actions":7,"high_actions":null}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{configured}");
        assert_eq!(configured["low_actions"], 0);
        assert_eq!(configured["effective_low_actions"], 0);
        assert_eq!(configured["effective_medium_actions"], 7);
        assert_eq!(configured["effective_high_actions"], 10);
        assert_eq!(configured["low_source"], "repository");
        assert_eq!(configured["high_source"], "deployment");

        let (status, invalid) = put_json_as(
            &app,
            Some(&owner),
            &uri,
            serde_json::json!({"low_actions":-1,"medium_actions":null,"high_actions":null}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        let (_, unchanged) = get_json_as(&app, Some(&owner), &uri).await;
        assert_eq!(unchanged["low_actions"], 0, "invalid replacement must not alter stored policy");

        let (_, binding) = post_json_as(
            &app,
            Some(&owner),
            &format!("/repos/{}/role-bindings", repo["id"].as_str().unwrap()),
            serde_json::json!({"subject":"budget-reader", "role":"reader"}),
        )
        .await;
        assert!(binding["id"].as_str().is_some(), "{binding}");
        let (status, _) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = put_json_as(&app, Some(&reader), &uri, serde_json::json!({"low_actions":2})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = delete_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = delete_as(&app, Some(&owner), &uri).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, cleared) = get_json_as(&app, Some(&owner), &uri).await;
        assert_eq!(cleared["low_actions"], serde_json::Value::Null);
        assert_eq!(cleared["effective_low_actions"], 100);
    }
