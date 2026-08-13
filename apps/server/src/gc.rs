//! Repository maintenance scheduling (P3-3, `ARCHITECTURE.md` §4.3) —
//! periodically claims the [`lease::GC`] job-kind lease for each known
//! repository and runs a real `git gc` (`GitBackend::gc`) if it wins the
//! claim. Same "process-lifetime background task" shape `outbox::spawn_relay`
//! already established (`tokio::spawn` + a sleep loop over a handful of
//! owned/cloned `AppState` fields, not `AppState` itself).
//!
//! **`try_acquire`, not `acquire_waiting`** — if another node already
//! holds a repository's `GC` lease this tick, this node skips it rather
//! than waiting. This is dedup (don't waste a whole redundant `git gc`
//! run), not mutual exclusion.
//!
//! **The `GC` lease deliberately does NOT serialize gc against a
//! concurrent push.** `PUSH` and `GC` are independent `job_kind`s on the
//! same [`lease`] table — a node can hold both at once on the same
//! repository, and that's fine: real `git gc`'s own concurrency safety
//! (loose-object pruning only ever touches objects older than
//! `gc.pruneExpire`, default two weeks; ref updates are atomic via file
//! locking; `pack-refs` reads a consistent snapshot) is what's supposed
//! to make a push landing mid-gc safe — not this lease. `apps/server`'s
//! own chaos test (`repeated_concurrent_push_during_gc_never_corrupts_the_repository`
//! in `main.rs`'s test module) is where that claim gets checked against
//! the real filesystem instead of just trusted from git's own
//! documentation.
//!
//! **Scheduling is real but intentionally simple for this phase**: a flat
//! periodic sweep of every repository (`MetadataRepository::list_all_repository_ids`),
//! one `git gc` per tick per repository this node wins the lease for. A
//! real deployment at scale would want smarter triggering (repo-size or
//! push-count based, staggered across a longer window rather than every
//! repo on the same tick) — out of scope here, see this task's own entry
//! in `tasks/phase-3-context.md`.

use crate::lease;
use git::GitBackend;
use metadata::MetadataRepository;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

pub fn spawn_scheduler(
    pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    metadata: Arc<dyn MetadataRepository>,
    node_id: String,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            run_once(&pool, git_backend.as_ref(), metadata.as_ref(), &node_id).await;
        }
    })
}

async fn run_once(pool: &PgPool, git_backend: &dyn GitBackend, metadata: &dyn MetadataRepository, node_id: &str) {
    let repo_ids = match metadata.list_all_repository_ids().await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!(error = %e, "gc scheduler: failed to list repositories, skipping this sweep");
            return;
        }
    };

    for repo_id in repo_ids {
        match lease::try_acquire(pool, repo_id.as_uuid(), lease::GC, node_id).await {
            Ok(Some(handle)) => {
                tracing::info!(repo_id = %repo_id, "gc scheduler: running git gc");
                if let Err(e) = git_backend.gc(repo_id).await {
                    tracing::error!(error = %e, repo_id = %repo_id, "gc scheduler: git gc failed");
                }
                if let Err(e) = lease::release(pool, &handle).await {
                    tracing::error!(error = %e, repo_id = %repo_id, "gc scheduler: failed to release the gc lease");
                }
            }
            Ok(None) => {
                // Another node already holds this repository's gc lease
                // this tick -- dedup, not a problem, so no log noise.
            }
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, "gc scheduler: failed to claim the gc lease");
            }
        }
    }
}
