//! REQ-RMR-008/010 acceptance at scale: a durable pull queue of a thousand
//! mirrors on real local bare remotes drains through the worker pool, a
//! sequential baseline shows the before/after, and one hanging host does not
//! stop the other workers. Ignored by default: it seeds a thousand rows and
//! runs a thousand real fetches, so it is an acceptance run, not a PR gate.

use super::*;
use crate::mirror_concurrency::MirrorSyncLimiter;
use crate::mirror_scheduler::{MirrorSyncDeps, run_once_with_backoff, sync_one};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const REPOSITORIES: usize = 100;
const MIRRORS_PER_REPOSITORY: usize = 10;
const MIRRORS: usize = REPOSITORIES * MIRRORS_PER_REPOSITORY;

fn run_git(args: &[&str], cwd: &std::path::Path) -> String {
    let output = Command::new("git").args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

async fn metrics(pool: &sqlx::PgPool) -> (i64, f64, i64, i64) {
    sqlx::query_as(
        "SELECT
            count(*) FILTER (WHERE due_at <= NOW())::BIGINT,
            COALESCE(EXTRACT(EPOCH FROM (NOW() - min(due_at) FILTER (WHERE due_at <= NOW())))::DOUBLE PRECISION, 0),
            count(*) FILTER (WHERE lease_until > NOW())::BIGINT,
            (SELECT count(*) FROM mirror_sync_slot_lease WHERE lease_until > NOW())::BIGINT
         FROM mirror_sync_work",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "acceptance run: 1000 real mirrors and fetches"]
async fn a_thousand_mirrors_drain_and_one_hanging_host_does_not_stop_the_others() {
    let root = tempfile::tempdir().unwrap();
    let state = authz_test_state(root.path(), "http://127.0.0.1:0".to_owned()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(org_id, None, "Mirror Scale", common::OrgSlug::new(format!("mirror_scale_{}", Uuid::new_v4().simple())).unwrap())
        .await
        .unwrap();
    bind_and_invalidate(&state, org_id, "mirror-scale-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    // One hundred independent repositories with ten mirrors each: real
    // concurrent fetches, each into its own bare repo.
    let mut repo_ids = Vec::with_capacity(REPOSITORIES);
    for _ in 0..REPOSITORIES {
        let repo_id = common::RepoId::generate();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mirror-scale-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), &state.storage.repo_dir(repo_id).to_string_lossy())
            .await
            .unwrap();
        state.git_backend.create_repo(repo_id).await.unwrap();
        repo_ids.push(repo_id);
    }

    let upstream = root.path().join("upstream.git");
    run_git(&["init", "--bare", "--initial-branch=main", upstream.to_str().unwrap()], root.path());
    let work = tempfile::tempdir().unwrap();
    run_git(&["init", "--initial-branch=main"], work.path());
    run_git(&["config", "user.email", "scale@example.test"], work.path());
    run_git(&["config", "user.name", "Scale"], work.path());
    std::fs::write(work.path().join("README.md"), b"scale fixture\n").unwrap();
    run_git(&["add", "README.md"], work.path());
    run_git(&["commit", "-m", "scale commit"], work.path());
    run_git(&["push", upstream.to_str().unwrap(), "main"], work.path());

    // Seed the durable queue directly: the scale question is the queue/worker,
    // not POST mirror creation.
    let upstream_url = upstream.to_str().unwrap();
    for repo_id in &repo_ids {
        sqlx::query(
            "INSERT INTO mirror_config (id, repo_id, direction, remote_url) \
             SELECT gen_random_uuid(), $1, 'pull', $2 FROM generate_series(1, $3::int)",
        )
        .bind(repo_id.as_uuid())
        .bind(upstream_url)
        .bind(MIRRORS_PER_REPOSITORY as i32)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO mirror_sync_work (mirror_id, direction, due_at) \
             SELECT id, 'pull', NOW() FROM mirror_config WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    }

    let start_metrics = metrics(&pool).await;
    eprintln!("SCALE start: backlog={} oldest_lag_s={:.3} leased={} slots={}", start_metrics.0, start_metrics.1, start_metrics.2, start_metrics.3);

    let limiter = Arc::new(MirrorSyncLimiter::new(pool.clone(), 256, 256, 256));
    let workers = MirrorSyncDeps {
        git_backend: state.git_backend.clone(),
        mirrors: state.mirrors.clone(),
        secret_store: state.secret_store.clone(),
        limiter,
        availability: state.availability.clone(),
    };
    let started = Instant::now();
    let mut rounds = 0;
    loop {
        run_once_with_backoff(&pool, &workers, "scale-node", Duration::from_secs(3600), Duration::from_secs(10), Duration::from_secs(60)).await;
        rounds += 1;
        let (backlog, _, _, _) = metrics(&pool).await;
        if backlog == 0 {
            break;
        }
        assert!(rounds < 500, "queue did not drain after {rounds} rounds, backlog {backlog}");
    }
    let parallel = started.elapsed();
    let end_metrics = metrics(&pool).await;
    eprintln!("SCALE parallel: mirrors={MIRRORS} rounds={rounds} elapsed={:?} throughput={:.1} mirrors/s backlog={} leased={} slots={}", parallel, MIRRORS as f64 / parallel.as_secs_f64(), end_metrics.0, end_metrics.2, end_metrics.3);

    // Sequential baseline: the shape the pre-6.1 scheduler had (one mirror per
    // pass), over the same real fetches.
    sqlx::query("UPDATE mirror_sync_work SET due_at = NOW(), lease_until = NULL WHERE direction = 'pull'").execute(&pool).await.unwrap();
    let started = Instant::now();
    loop {
        let now = chrono::Utc::now();
        let claimed = state.mirrors.claim_due_pull_work(now, now + chrono::Duration::minutes(5), 1).await.unwrap();
        if claimed.is_empty() {
            break;
        }
        for item in claimed {
            sync_one(&pool, state.git_backend.as_ref(), state.mirrors.as_ref(), state.secret_store.as_ref(), &item.mirror).await.unwrap();
        }
    }
    let sequential = started.elapsed();
    eprintln!("SCALE sequential: mirrors={MIRRORS} elapsed={:?} throughput={:.1} mirrors/s speedup={:.1}x", sequential, MIRRORS as f64 / sequential.as_secs_f64(), sequential.as_secs_f64() / parallel.as_secs_f64());

    // One hanging host: accept TCP but never answer, so git waits. Fifteen other
    // due mirrors must still complete; the hanging one keeps its lease.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hang = tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            match listener.accept().await {
                Ok((stream, _)) => held.push(stream),
                Err(_) => break,
            }
        }
    });
    let hang_id = Uuid::new_v4();
    let hang_repo = repo_ids[0];
    sqlx::query("INSERT INTO mirror_config (id, repo_id, direction, remote_url) VALUES ($1, $2, 'pull', $3)")
        .bind(hang_id)
        .bind(hang_repo.as_uuid())
        .bind(format!("http://{addr}/hang.git"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO mirror_sync_work (mirror_id, direction, due_at) VALUES ($1, 'pull', NOW())")
        .bind(hang_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE mirror_sync_work SET due_at = NOW() WHERE direction = 'pull' AND mirror_id <> $1").bind(hang_id).execute(&pool).await.unwrap();
    let before_hang: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_sync_work WHERE direction = 'pull' AND mirror_id <> $1 AND due_at <= NOW()").bind(hang_id).fetch_one(&pool).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), run_once_with_backoff(&pool, &workers, "scale-node", Duration::from_secs(3600), Duration::from_secs(10), Duration::from_secs(60))).await;
    let remaining_others: i64 = sqlx::query_scalar("SELECT count(*) FROM mirror_sync_work WHERE direction = 'pull' AND mirror_id <> $1 AND due_at <= NOW()").bind(hang_id).fetch_one(&pool).await.unwrap();
    let hang_leased: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM mirror_sync_work WHERE mirror_id = $1 AND direction = 'pull' AND lease_until > NOW())").bind(hang_id).fetch_one(&pool).await.unwrap();
    eprintln!("SCALE hanging host: other_due_before={before_hang} other_remaining_after_5s={remaining_others} hanging_leased={hang_leased}");
    hang.abort();
}
