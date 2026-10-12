//! Backlog item 8: releases, tags, and artifact attachment
//! (`releases.rs`). Real git tags, real Postgres `release`/
//! `release_asset` rows, and — for the asset tests — a real presigned
//! PUT/GET round trip against the real dev MinIO `build_state` already
//! wires every test in this file up to (see `blob_store`'s own doc at
//! its construction site).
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
