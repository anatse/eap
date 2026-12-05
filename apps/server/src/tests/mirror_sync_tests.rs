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
        state.mirrors.as_ref(),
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
        state.mirrors.as_ref(),
        &serde_json::to_vec(&push_event).unwrap(),
    )
    .await;
    assert!(
        matches!(push_outcome, crate::dlq::HandlerOutcome::Handled),
        "a repository event records durable push work: {push_outcome:?}"
    );
    let workers = crate::mirror_scheduler::MirrorSyncDeps {
        git_backend: state.git_backend.clone(),
        mirrors: state.mirrors.clone(),
        secret_store: state.secret_store.clone(),
        limiter: state.mirror_sync_limiter.clone(),
        availability: state.availability.clone(),
    };
    crate::mirror_scheduler::run_push_once(&pool, &workers, std::time::Duration::from_secs(10), std::time::Duration::from_secs(35)).await;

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

async fn mirror_test_state(repo_root: &std::path::Path, label: &str) -> (crate::AppState, common::OrgId, common::RepoId) {
    let state = authz_test_state(repo_root, "http://127.0.0.1:0".to_owned()).await;
    let org_id = common::OrgId::generate();
    let org_name = format!("Mirror {label}");
    state
        .organizations
        .create_organization(org_id, None, &org_name, common::OrgSlug::new(format!("mirror_{}_{}", label, Uuid::new_v4().simple())).unwrap())
        .await
        .unwrap();
    bind_and_invalidate(&state, org_id, "mirror-push-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let repo_id = common::RepoId::generate();
    state
        .metadata
        .create_repository(
            repo_id,
            common::RepoPath::new(format!("mirror-{}-{}", label.to_lowercase(), Uuid::new_v4().simple())).unwrap(),
            Some(org_id.as_uuid()),
            &state.storage.repo_dir(repo_id).to_string_lossy(),
        )
        .await
        .unwrap();
    state.git_backend.create_repo(repo_id).await.unwrap();
    (state, org_id, repo_id)
}

fn mirror_workers(state: &crate::AppState) -> crate::mirror_scheduler::MirrorSyncDeps {
    crate::mirror_scheduler::MirrorSyncDeps {
        git_backend: state.git_backend.clone(),
        mirrors: state.mirrors.clone(),
        secret_store: state.secret_store.clone(),
        limiter: state.mirror_sync_limiter.clone(),
        availability: state.availability.clone(),
    }
}

/// REQ-RMR-010: creating a push mirror on a repository that already has
/// history fills the external remote without a new platform commit.
#[tokio::test]
async fn a_new_push_mirror_sends_existing_history_without_a_new_commit() {
    let repo_root = tempfile::tempdir().unwrap();
    let (state, _org, repo_id) = mirror_test_state(repo_root.path(), "PushInitial").await;
    let pool = state.db_pool.clone();

    let work = tempfile::tempdir().unwrap();
    run_git(&["init", "--initial-branch=main"], work.path());
    run_git(&["config", "user.email", "mirror-push@example.test"], work.path());
    run_git(&["config", "user.name", "Mirror Push"], work.path());
    std::fs::write(work.path().join("README.md"), b"history before the mirror\n").unwrap();
    run_git(&["add", "README.md"], work.path());
    run_git(&["commit", "-m", "pre-mirror commit"], work.path());
    let platform_head = run_git(&["rev-parse", "HEAD"], work.path());
    run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "main"], work.path());

    let upstream = repo_root.path().join("push-upstream.git");
    run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], repo_root.path());
    let mirror_id = Uuid::new_v4();
    state
        .mirrors
        .create_mirror(mirror_id, repo_id, MirrorDirection::Push, upstream.to_str().unwrap(), None)
        .await
        .unwrap();
    crate::mirror_scheduler::run_push_once(&pool, &mirror_workers(&state), std::time::Duration::from_secs(10), std::time::Duration::from_secs(35)).await;

    let remote_head = run_git(&["--git-dir", upstream.to_str().unwrap(), "rev-parse", "refs/heads/main"], repo_root.path());
    assert_eq!(remote_head, platform_head, "the mirror must send the refs the repository already had");
    let work_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_sync_work WHERE mirror_id = $1 AND direction = 'push'")
        .bind(mirror_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(work_rows, 0, "a successful initial push clears its durable work");
    let status: Option<String> = sqlx::query_scalar("SELECT last_push_status FROM mirror_config WHERE id = $1")
        .bind(mirror_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status.as_deref(), Some("success"));
}

/// REQ-RMR-010: a temporarily unavailable external host leaves the push in the
/// durable queue with a later due time and a real diagnostic, not a lost event.
#[tokio::test]
async fn an_unavailable_push_host_is_retried_later_instead_of_lost() {
    let repo_root = tempfile::tempdir().unwrap();
    let (state, _org, repo_id) = mirror_test_state(repo_root.path(), "PushRetry").await;
    let pool = state.db_pool.clone();
    let mirror_id = Uuid::new_v4();
    state
        .mirrors
        .create_mirror(mirror_id, repo_id, MirrorDirection::Push, "http://127.0.0.1:1/unreachable.git", None)
        .await
        .unwrap();

    let before = chrono::Utc::now();
    crate::mirror_scheduler::run_push_once(&pool, &mirror_workers(&state), std::time::Duration::from_secs(10), std::time::Duration::from_secs(35)).await;

    let (due_at, lease_until, attempts, last_error): (chrono::DateTime<chrono::Utc>, Option<chrono::DateTime<chrono::Utc>>, i32, Option<String>) = sqlx::query_as(
        "SELECT due_at, lease_until, attempts, last_error FROM mirror_sync_work WHERE mirror_id = $1 AND direction = 'push'",
    )
    .bind(mirror_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(due_at > before + chrono::Duration::seconds(5), "the retry is scheduled in the future: {due_at}");
    assert!(lease_until.is_none(), "the failed attempt releases its lease");
    assert_eq!(attempts, 1);
    assert!(last_error.as_deref().is_some_and(|error| !error.is_empty()), "the failure keeps its real diagnostic");

    // A second pass before the retry is due claims nothing: the backoff is real,
    // not a hot loop on the same broken host.
    crate::mirror_scheduler::run_push_once(&pool, &mirror_workers(&state), std::time::Duration::from_secs(10), std::time::Duration::from_secs(35)).await;
    let attempts_after: i32 = sqlx::query_scalar("SELECT attempts FROM mirror_sync_work WHERE mirror_id = $1 AND direction = 'push'")
        .bind(mirror_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts_after, 1, "a not-yet-due retry is not claimed early");
}

/// REQ-RMR-011: two clicks before the run are one piece of work and one
/// history attempt; a direction the mirror does not serve is refused.
#[tokio::test]
async fn a_manual_sync_is_idempotent_and_lands_in_history_once() {
    let repo_root = tempfile::tempdir().unwrap();
    let (state, _org, repo_id) = mirror_test_state(repo_root.path(), "ManualSync").await;
    let pool = state.db_pool.clone();

    let work = tempfile::tempdir().unwrap();
    run_git(&["init", "--initial-branch=main"], work.path());
    run_git(&["config", "user.email", "manual-sync@example.test"], work.path());
    run_git(&["config", "user.name", "Manual Sync"], work.path());
    std::fs::write(work.path().join("README.md"), b"manual sync history\n").unwrap();
    run_git(&["add", "README.md"], work.path());
    run_git(&["commit", "-m", "pre-manual-sync"], work.path());
    let platform_head = run_git(&["rev-parse", "HEAD"], work.path());
    run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "main"], work.path());

    let upstream = repo_root.path().join("manual-upstream.git");
    run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], repo_root.path());
    let mirror_id = Uuid::new_v4();
    state
        .mirrors
        .create_mirror(mirror_id, repo_id, MirrorDirection::Push, upstream.to_str().unwrap(), None)
        .await
        .unwrap();

    let admin = authenticated_as(&pool, "mirror-push-admin").await;
    let app = build_app(state.clone());
    let endpoint = format!("/repos/{repo_id}/mirrors/{mirror_id}/sync");
    let (first, first_body) = post_json_as(&app, Some(&admin), &endpoint, serde_json::json!({"direction": "push"})).await;
    let (second, second_body) = post_json_as(&app, Some(&admin), &endpoint, serde_json::json!({"direction": "push"})).await;
    assert_eq!(first, StatusCode::ACCEPTED, "the first click queues: {first_body}");
    assert_eq!(second, StatusCode::ACCEPTED, "the repeated click queues the same work: {second_body}");
    let work_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_sync_work WHERE mirror_id = $1 AND direction = 'push'")
        .bind(mirror_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(work_rows, 1, "two clicks are one durable work row");

    crate::mirror_scheduler::run_push_once(&pool, &mirror_workers(&state), std::time::Duration::from_secs(10), std::time::Duration::from_secs(35)).await;
    let remote_head = run_git(&["--git-dir", upstream.to_str().unwrap(), "rev-parse", "refs/heads/main"], repo_root.path());
    assert_eq!(remote_head, platform_head, "the worker performed the queued push");
    let (history_status, history) = get_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/mirrors/{mirror_id}/syncs")).await;
    assert_eq!(history_status, StatusCode::OK, "got {history}");
    let attempts = history.as_array().unwrap();
    assert_eq!(attempts.len(), 1, "two clicks produced one attempt: {history}");
    assert_eq!(attempts[0]["direction"], "push");
    assert_eq!(attempts[0]["status"], "success");

    let pull_id = Uuid::new_v4();
    state
        .mirrors
        .create_mirror(pull_id, repo_id, MirrorDirection::Pull, upstream.to_str().unwrap(), None)
        .await
        .unwrap();
    let (wrong_status, wrong_body) = post_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/mirrors/{pull_id}/sync"), serde_json::json!({"direction": "push"})).await;
    assert_eq!(wrong_status, StatusCode::BAD_REQUEST, "a pull-only mirror cannot be pushed: {wrong_body}");
}

/// REQ-RMR-013: the repository list carries each mirror's direction and
/// per-direction state in the same response; a repository without a mirror
/// has no summary at all, and no remote URL or secret is exposed.
#[tokio::test]
async fn the_repository_list_carries_the_mirror_summary_in_bulk() {
    let repo_root = tempfile::tempdir().unwrap();
    let (state, org_id, pull_repo) = mirror_test_state(repo_root.path(), "ListSummary").await;
    let pool = state.db_pool.clone();
    let push_repo = common::RepoId::generate();
    let plain_repo = common::RepoId::generate();
    for id in [push_repo, plain_repo] {
        state
            .metadata
            .create_repository(
                id,
                common::RepoPath::new(format!("summary-{}", Uuid::new_v4().simple())).unwrap(),
                Some(org_id.as_uuid()),
                &state.storage.repo_dir(id).to_string_lossy(),
            )
            .await
            .unwrap();
    }
    let pull_mirror = Uuid::new_v4();
    let push_mirror = Uuid::new_v4();
    state.mirrors.create_mirror(pull_mirror, pull_repo, MirrorDirection::Pull, "https://example.invalid/private-pull.git", None).await.unwrap();
    state.mirrors.create_mirror(push_mirror, push_repo, MirrorDirection::Push, "https://example.invalid/private-push.git", None).await.unwrap();
    state.mirrors.record_sync_result(pull_mirror, MirrorDirection::Pull, "success", chrono::Utc::now()).await.unwrap();
    state.mirrors.record_sync_result(push_mirror, MirrorDirection::Push, "error: rejected", chrono::Utc::now()).await.unwrap();

    let admin = authenticated_as(&pool, "mirror-push-admin").await;
    let app = build_app(state.clone());
    let (status, body) = get_json_as(&app, Some(&admin), &format!("/repos?org_id={org_id}")).await;
    assert_eq!(status, StatusCode::OK, "got {body}");
    let rows = body.as_array().unwrap();
    let row = |id: common::RepoId| rows.iter().find(|row| row["id"] == id.as_uuid().to_string()).unwrap_or_else(|| panic!("repo {id} in {body}"));

    let pull = row(pull_repo);
    assert_eq!(pull["mirror"]["mirrors"][0]["direction"], "pull");
    assert_eq!(pull["mirror"]["mirrors"][0]["last_pull_status"], "success");
    assert!(pull["mirror"]["mirrors"][0].get("remote_url").is_none(), "the summary never carries the remote URL");
    assert!(pull["mirror"]["mirrors"][0].get("credentials_secret_id").is_none());
    assert_eq!(pull["can_admin"], true);

    let push = row(push_repo);
    assert_eq!(push["mirror"]["mirrors"][0]["direction"], "push");
    assert_eq!(push["mirror"]["mirrors"][0]["last_push_status"], "error: rejected");
    assert!(push["mirror"]["mirrors"][0]["last_pull_status"].is_null());

    let plain = row(plain_repo);
    assert!(plain.get("mirror").is_none(), "a repository without a mirror has no summary: {plain}");

    // REQ-RMR-013: the same summary is visible to a reader who is not an
    // admin; only the admin-only history link is withheld.
    bind_and_invalidate(&state, org_id, "mirror-reader", metadata::Role::Reader, metadata::Effect::Allow).await;
    let reader = authenticated_as(&pool, "mirror-reader").await;
    let (reader_status, reader_body) = get_json_as(&app, Some(&reader), &format!("/repos?org_id={org_id}")).await;
    assert_eq!(reader_status, StatusCode::OK, "got {reader_body}");
    let reader_rows = reader_body.as_array().unwrap();
    let reader_pull = reader_rows.iter().find(|row| row["id"] == pull_repo.as_uuid().to_string()).unwrap();
    assert_eq!(reader_pull["mirror"]["mirrors"][0]["last_pull_status"], "success", "a reader sees the mirror summary: {reader_pull}");
    assert_eq!(reader_pull["can_admin"], false, "a reader cannot open the admin-only history");
    assert!(reader_pull["mirror"]["mirrors"][0].get("remote_url").is_none());
}
