use super::*;
use metadata::MirrorDirection;
use std::process::Command;

fn run_git(args: &[&str], cwd: &std::path::Path) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[tokio::test]
async fn both_pull_records_safe_history_and_correlated_events_skip_the_real_push_consumer() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_owned()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Mirror Sync Org",
            common::OrgSlug::new(format!("mirror_sync_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org_id,
        "mirror-sync-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    let repo_id = common::RepoId::generate();
    state
        .metadata
        .create_repository(
            repo_id,
            common::RepoPath::new(format!("mirror-sync-{}", Uuid::new_v4().simple())).unwrap(),
            Some(org_id.as_uuid()),
            &state.storage.repo_dir(repo_id).to_string_lossy(),
        )
        .await
        .unwrap();
    state.git_backend.create_repo(repo_id).await.unwrap();

    let upstream = repo_root.path().join("upstream.git");
    run_git(
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            upstream.to_str().unwrap(),
        ],
        repo_root.path(),
    );
    let work = tempfile::tempdir().unwrap();
    run_git(&["init", "--initial-branch=main"], work.path());
    run_git(
        &["config", "user.email", "mirror-sync@example.test"],
        work.path(),
    );
    run_git(&["config", "user.name", "Mirror Sync"], work.path());
    std::fs::write(work.path().join("base.txt"), b"base\n").unwrap();
    run_git(&["add", "base.txt"], work.path());
    run_git(&["commit", "-m", "base"], work.path());
    run_git(&["push", upstream.to_str().unwrap(), "main"], work.path());
    run_git(&["checkout", "-b", "remote-feature"], work.path());
    std::fs::write(work.path().join("feature.txt"), b"remote feature\n").unwrap();
    run_git(&["add", "feature.txt"], work.path());
    run_git(&["commit", "-m", "remote feature"], work.path());
    run_git(
        &["push", upstream.to_str().unwrap(), "remote-feature"],
        work.path(),
    );
    run_git(&["checkout", "main"], work.path());

    let mirror_work = tempfile::tempdir().unwrap();
    let mirror_checkout = mirror_work.path().join("checkout");
    run_git(
        &[
            "clone",
            upstream.to_str().unwrap(),
            mirror_checkout.to_str().unwrap(),
        ],
        mirror_work.path(),
    );
    let shared_base = run_git(&["rev-parse", "main"], &mirror_checkout);
    run_git(
        &["config", "user.email", "local@example.test"],
        &mirror_checkout,
    );
    run_git(&["config", "user.name", "Local Work"], &mirror_checkout);
    std::fs::write(mirror_checkout.join("local.txt"), b"local commit\n").unwrap();
    run_git(&["add", "local.txt"], &mirror_checkout);
    run_git(&["commit", "-m", "local only"], &mirror_checkout);
    let local_head = run_git(&["rev-parse", "main"], &mirror_checkout);
    run_git(
        &[
            "push",
            state.storage.repo_dir(repo_id).to_str().unwrap(),
            "main",
        ],
        &mirror_checkout,
    );
    run_git(
        &[
            "--git-dir",
            state.storage.repo_dir(repo_id).to_str().unwrap(),
            "update-ref",
            "refs/heads/remote-feature",
            &shared_base,
        ],
        repo_root.path(),
    );

    std::fs::write(work.path().join("remote.txt"), b"remote advance\n").unwrap();
    run_git(&["add", "remote.txt"], work.path());
    run_git(&["commit", "-m", "remote advance"], work.path());
    run_git(&["push", upstream.to_str().unwrap(), "main"], work.path());
    let remote_feature_head = run_git(&["rev-parse", "remote-feature"], work.path());

    let mirror_id = Uuid::new_v4();
    let mirror = state
        .mirrors
        .create_mirror(
            mirror_id,
            repo_id,
            MirrorDirection::Both,
            upstream.to_str().unwrap(),
            None,
        )
        .await
        .unwrap();
    let report = crate::mirror_scheduler::sync_one(
        &pool,
        state.git_backend.as_ref(),
        state.mirrors.as_ref(),
        state.secret_store.as_ref(),
        &mirror,
    )
    .await
    .unwrap();
    let local_head_after = run_git(
        &[
            "--git-dir",
            state.storage.repo_dir(repo_id).to_str().unwrap(),
            "rev-parse",
            "refs/heads/main",
        ],
        repo_root.path(),
    );
    assert_eq!(
        local_head_after, local_head,
        "bidirectional pull must preserve the diverged local main"
    );
    let fast_forward_head = run_git(
        &[
            "--git-dir",
            state.storage.repo_dir(repo_id).to_str().unwrap(),
            "rev-parse",
            "refs/heads/remote-feature",
        ],
        repo_root.path(),
    );
    assert_eq!(
        fast_forward_head, remote_feature_head,
        "a local branch may advance when the incoming ref is a fast-forward"
    );
    assert_eq!(report.diverged_refs, vec!["refs/heads/main"]);
    assert_eq!(
        report
            .updated_refs
            .iter()
            .map(|reference| reference.name.as_str())
            .collect::<Vec<_>>(),
        vec!["refs/heads/remote-feature"]
    );

    let event: serde_json::Value = sqlx::query_scalar("SELECT payload FROM outbox WHERE payload->>'origin_mirror_id' = $1 AND payload->>'ref' = 'refs/heads/remote-feature' ORDER BY created_at DESC LIMIT 1")
        .bind(mirror_id.to_string()).fetch_one(&pool).await.unwrap();
    assert!(
        event["sync_attempt_id"].as_str().is_some(),
        "mirror event must carry attempt correlation"
    );
    sqlx::query(
        "UPDATE mirror_config SET remote_url = 'http://127.0.0.1:1/unreachable.git' WHERE id = $1",
    )
    .bind(mirror_id)
    .execute(&pool)
    .await
    .unwrap();
    let outcome = crate::push_mirror_indexer::push_mirrors_for_event(
        &pool,
        state.git_backend.as_ref(),
        state.mirrors.as_ref(),
        state.secret_store.as_ref(),
        state.mirror_sync_limiter.as_ref(),
        state.availability.as_ref(),
        &serde_json::to_vec(&event).unwrap(),
    )
    .await;
    assert!(
        matches!(outcome, crate::dlq::HandlerOutcome::Handled),
        "the real event consumer must skip the correlated source mirror: {outcome:?}"
    );
    let attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mirror_sync_attempt WHERE mirror_id = $1")
            .bind(mirror_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        attempts, 1,
        "the skipped echo must not create a push attempt"
    );

    let admin = authenticated_as(&pool, "mirror-sync-admin").await;
    let app = build_app(state.clone());
    let (status, history) = get_json_as(
        &app,
        Some(&admin),
        &format!("/repos/{repo_id}/mirrors/{mirror_id}/syncs"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "got {history}");
    assert_eq!(history[0]["direction"], "pull", "the attempt names the direction it actually ran");
    assert_eq!(history[0]["status"], "partial");
    assert_eq!(history[0]["updated_refs"][0], "refs/heads/remote-feature");
    assert_eq!(history[0]["rejected_refs"][0], "refs/heads/main");
    assert!(history[0]["duration_ms"].as_i64().is_some());

    // REQ-RMR-009: the same `both` mirror now gets a rejected push (local main
    // diverged from the remote). The pull's own state must survive it, and the
    // history must name the push direction, not the configured `both`.
    sqlx::query("UPDATE mirror_config SET remote_url = $1 WHERE id = $2")
        .bind(upstream.to_str().unwrap())
        .bind(mirror_id)
        .execute(&pool)
        .await
        .unwrap();
    let push_event = serde_json::json!({
        "repo": repo_id.as_uuid().to_string(),
        "ref": "refs/heads/main",
        "old": shared_base,
        "new": local_head,
    });
    let push_outcome = crate::push_mirror_indexer::push_mirrors_for_event(
        &pool,
        state.git_backend.as_ref(),
        state.mirrors.as_ref(),
        state.secret_store.as_ref(),
        state.mirror_sync_limiter.as_ref(),
        state.availability.as_ref(),
        &serde_json::to_vec(&push_event).unwrap(),
    )
    .await;
    assert!(
        matches!(push_outcome, crate::dlq::HandlerOutcome::Retry(_)),
        "a rejected non-fast-forward push must stay retryable: {push_outcome:?}"
    );

    let (list_status, mirrors_body) = get_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/mirrors")).await;
    assert_eq!(list_status, StatusCode::OK, "got {mirrors_body}");
    let listed = mirrors_body.as_array().unwrap().iter().find(|m| m["id"] == mirror_id.to_string()).unwrap();
    assert!(listed["last_pull_status"].as_str().unwrap_or_default().starts_with("partial"), "a failed push must not hide the pull's own state: {listed}");
    let push_status = listed["last_push_status"].as_str().unwrap_or_default();
    assert!(push_status.starts_with("error"), "the rejected push is visible on its own direction: {listed}");
    assert!(listed["last_pull_synced_at"].is_string());
    assert!(listed["last_push_synced_at"].is_string());

    let (history_status, history) = get_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/mirrors/{mirror_id}/syncs")).await;
    assert_eq!(history_status, StatusCode::OK, "got {history}");
    let rows = history.as_array().unwrap();
    let pull_row = rows.iter().find(|row| row["direction"] == "pull").expect("the pull attempt names its own direction");
    let push_row = rows.iter().find(|row| row["direction"] == "push").expect("the push attempt names its own direction");
    assert_eq!(pull_row["status"], "partial");
    assert_eq!(push_row["status"], "error");
    assert!(push_row["rejected_refs"].as_array().is_some_and(|refs| !refs.is_empty()), "the rejected ref stays in history: {push_row}");
    assert!(rows.iter().all(|row| row["direction"] != "both"), "no attempt is recorded as the configured `both`");
}

/// REQ-RMR-009: a pull that transfers nothing is its own state, not a
/// success badge that makes an idle mirror look freshly synchronised.
#[tokio::test]
async fn an_unchanged_pull_is_reported_as_nothing_to_transfer() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_owned()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Mirror Empty Org",
            common::OrgSlug::new(format!("mirror_empty_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(&state, org_id, "mirror-empty-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let repo_id = common::RepoId::generate();
    state
        .metadata
        .create_repository(
            repo_id,
            common::RepoPath::new(format!("mirror-empty-{}", Uuid::new_v4().simple())).unwrap(),
            Some(org_id.as_uuid()),
            &state.storage.repo_dir(repo_id).to_string_lossy(),
        )
        .await
        .unwrap();
    state.git_backend.create_repo(repo_id).await.unwrap();

    let upstream = repo_root.path().join("upstream.git");
    run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], repo_root.path());
    let work = tempfile::tempdir().unwrap();
    run_git(&["init", "--initial-branch=main"], work.path());
    run_git(&["config", "user.email", "mirror-empty@example.test"], work.path());
    run_git(&["config", "user.name", "Mirror Empty"], work.path());
    std::fs::write(work.path().join("base.txt"), b"base\n").unwrap();
    run_git(&["add", "base.txt"], work.path());
    run_git(&["commit", "-m", "base"], work.path());
    run_git(&["push", upstream.to_str().unwrap(), "main"], work.path());
    // The platform repository already carries the same commit, so the pull
    // has real refs to compare and genuinely nothing to transfer.
    run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "main"], work.path());

    let mirror_id = Uuid::new_v4();
    let mirror = state
        .mirrors
        .create_mirror(mirror_id, repo_id, MirrorDirection::Pull, upstream.to_str().unwrap(), None)
        .await
        .unwrap();
    let report = crate::mirror_scheduler::sync_one(
        &pool,
        state.git_backend.as_ref(),
        state.mirrors.as_ref(),
        state.secret_store.as_ref(),
        &mirror,
    )
    .await
    .unwrap();
    assert!(report.updated_refs.is_empty(), "the fixture has nothing to fetch: {report:?}");

    let admin = authenticated_as(&pool, "mirror-empty-admin").await;
    let app = build_app(state);
    let (list_status, mirrors_body) = get_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/mirrors")).await;
    assert_eq!(list_status, StatusCode::OK, "got {mirrors_body}");
    let listed = mirrors_body.as_array().unwrap().iter().find(|m| m["id"] == mirror_id.to_string()).unwrap();
    assert_eq!(listed["last_pull_status"], "nothing", "an empty transfer is not a success: {listed}");
    assert!(listed["last_pull_synced_at"].is_string());

    let (history_status, history) = get_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/mirrors/{mirror_id}/syncs")).await;
    assert_eq!(history_status, StatusCode::OK, "got {history}");
    assert_eq!(history[0]["direction"], "pull");
    assert_eq!(history[0]["status"], "nothing");
    assert_eq!(history[0]["updated_refs"].as_array().unwrap().len(), 0);
}
