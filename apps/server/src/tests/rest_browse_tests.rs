use super::*;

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
        assert_eq!(diff["next_offset"], serde_json::Value::Null, "two files fit the default page: {diff}");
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

        let (status, page) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff?offset=0&limit=1")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["files"].as_array().unwrap().len(), 2, "a page still carries the complete path list: {page}");
        assert_eq!(page["next_offset"], 1, "the next window starts after the one file whose content was loaded: {page}");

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

    #[tokio::test]
    async fn a_single_file_diff_window_recovers_content_omitted_by_the_page_budget() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrdiffselecttest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "--allow-empty", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-b", "feature"], w).await;
        let line = "0123456789abcdeé\n";
        let line_count = 6 * 1024 * 1024 / line.len();
        std::fs::write(work.path().join("a-prefix.txt"), line.repeat(3 * 1024 * 1024 / line.len())).unwrap();
        std::fs::write(work.path().join("z-selected.txt"), line.repeat(line_count)).unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "add files larger than the shared budget"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;
        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "add two files" }),
        ).await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();

        let (status, page) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["truncated"], true, "the aggregate page must remain bounded: {page}");
        let selected = page["files"].as_array().unwrap().iter().find(|file| file["path"] == "z-selected.txt").unwrap();
        assert_eq!(selected["truncated"], true, "the second file was omitted only because the first spent the page budget: {page}");
        let target_oid = page["target_oid"].as_str().unwrap();
        let source_oid = page["source_oid"].as_str().unwrap();
        let wrong_target_oid = target_oid.strip_prefix('0').map_or_else(|| format!("0{target_oid}"), |rest| format!("1{rest}"));
        let stale_url = format!("/repos/{repo_id}/merge-requests/{mr_id}/diff-file?path=z-selected.txt&target_oid={wrong_target_oid}&source_oid={source_oid}");
        let (stale_status, _) = get_json_as(&app, Some(&alice), &stale_url).await;
        assert_eq!(stale_status, StatusCode::CONFLICT, "a page from another diff snapshot is rejected");

        let mut offset = 0;
        let mut page_count = 0;
        let mut first_page = String::new();
        let last_page;
        let mut all_content = String::new();
        loop {
            let url = format!("/repos/{repo_id}/merge-requests/{mr_id}/diff-file?path=z-selected.txt&target_oid={target_oid}&source_oid={source_oid}&offset={offset}");
            let (status, page) = get_json_as(&app, Some(&alice), &url).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let content = page["content"].as_str().unwrap();
            assert!(content.len() <= 256 * 1024, "each response stays within its fixed byte budget");
            if page_count == 0 { first_page = content.to_owned(); }
            all_content.push_str(content);
            page_count += 1;
            match page["next_offset"].as_u64() {
                Some(next) => offset = next as usize,
                None => {
                    last_page = content.to_owned();
                    break;
                }
            }
        }
        assert!(page_count > 1, "the selected file is exposed in multiple pages");
        assert!(first_page.starts_with("diff --git a/z-selected.txt b/z-selected.txt"));
        assert!(last_page.contains("0123456789abcde"), "the last page contains actual changed content");
        assert_eq!(all_content.matches("+0123456789abcdeé").count(), line_count, "all Unicode file lines survive page boundaries");

        let (unauthorized, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff-file?path=z-selected.txt")).await;
        assert_eq!(unauthorized, StatusCode::UNAUTHORIZED, "the file-content page keeps the same read authorization");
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
