//! Lease-scheduled sweep + burst coalescing for `architecture/conformance`
//! (task 8d-4e, plan §8.9's "schedule" half + §10.8/`S-20`). Two real
//! background loops, both sharing [`lease::ARCH_CONFORMANCE`] with each
//! other so they can never do the same repository's real work twice at
//! once (`3-C9`):
//!
//! - [`spawn_scheduler`]/[`run_once`] — a flat periodic sweep of every
//!   "bound" repo (`ArchitectureStore::list_repos_with_model`, `8d-4b`),
//!   the same `gc.rs`/`mirror_scheduler.rs` shape: claim the lease,
//!   do the real work if won, release. Catches drift from causes a push
//!   never announces — an inventory edit, a SCIP reindex — plan §8.9's
//!   own reasoning for why a schedule exists *alongside* a push trigger,
//!   not instead of one.
//! - [`spawn_debounce_flusher`]/[`flush_dirty`] — the coalescing half.
//!   `architecture_conformance_trigger.rs` (`8d-4d`) no longer calls
//!   `run_and_publish` directly on every push; it marks `(repo_id,
//!   branch)` dirty with the pushed sha (`mark_dirty`,
//!   `architecture_conformance_dirty`, `0052`), replacing any earlier
//!   mark rather than accumulating one row per push. This loop ticks
//!   far more often than the sweep and claims whatever's been dirty for
//!   at least [`COALESCE_WINDOW`] — a burst of N pushes to the same
//!   branch inside that window collapses into exactly one real
//!   `run_and_publish` call, for the *last* sha only (`S-20`).
//!
//! **No existing primitive did this — real, new work, not a `lease.rs`
//! call site.** `try_acquire`'s own dedup only protects one tick from
//! running on more than one node at once; it does nothing for a *rapid
//! sequence* of ticks on one repo, which is the actual shape a push
//! burst takes. `architecture_conformance_dirty`'s own claim step
//! (`DELETE ... WHERE marked_at = $3 RETURNING sha`) is what makes this
//! race-safe: a fresh mark that lands *while* a flush is already running
//! for the old value simply doesn't match that `DELETE`'s `WHERE`
//! clause, so it survives untouched for the next tick rather than being
//! silently lost.

use crate::architecture_conformance::{run_and_publish, ConformanceDeps};
use crate::lease;
use crate::merge_requests::resolve_branch_tip;
use common::{Oid, RepoId};
use sqlx::PgPool;
use std::time::Duration;

/// Real home is `metadata::architecture_conformance::mark_dirty` — a
/// dependency both `apps/server` and `crates/agentgw` share, unlike this
/// module, so the MCP-opened-MR path (`crates/agentgw::open_one_merge_request`)
/// can call the exact same upsert this scheduler's own REST call site does.
/// Re-exported here so this module's own callers and doc comments below
/// don't need to change.
pub use metadata::architecture_conformance::mark_dirty;

/// How long a `(repo_id, branch)` must have sat dirty, untouched by a
/// newer push, before [`flush_dirty`] will claim and run it — the actual
/// coalescing window: every push inside it collapses into the one run
/// that happens once it elapses.
const COALESCE_WINDOW: Duration = Duration::from_secs(2);

pub fn spawn_scheduler(pool: PgPool, deps: ConformanceDeps, node_id: String, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            run_once(&pool, &deps, &node_id).await;
        }
    })
}

/// One sweep tick: every bound repo's own current default-branch tip,
/// lease-deduped across nodes. A repo with no resolvable default branch
/// (an empty repo, or `resolve_head` returning `None`) is skipped —
/// there is no commit to check yet, not an error.
pub async fn run_once(pool: &PgPool, deps: &ConformanceDeps, node_id: &str) {
    let repo_ids = match deps.architecture.list_repos_with_model().await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!(error = %e, "architecture-conformance sweep: failed to list bound repos, skipping this sweep");
            return;
        }
    };
    for repo_id in repo_ids {
        let head_branch = match deps.git_backend.resolve_head(repo_id).await {
            Ok(Some(branch)) => branch,
            Ok(None) => continue, // no default branch resolvable yet -- nothing to sweep
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, "architecture-conformance sweep: failed to resolve the default branch");
                continue;
            }
        };
        let sha = match resolve_branch_tip(deps.git_backend.as_ref(), repo_id, &head_branch).await {
            Ok(oid) => oid,
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, "architecture-conformance sweep: failed to resolve the default branch tip");
                continue;
            }
        };
        run_under_lease(pool, deps, node_id, repo_id, &sha, "sweep").await;
    }
}

pub fn spawn_debounce_flusher(pool: PgPool, deps: ConformanceDeps, node_id: String, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            flush_dirty(&pool, &deps, &node_id, COALESCE_WINDOW, None).await;
        }
    })
}

/// One flush tick: claims and runs every `(repo_id, branch)` that has
/// sat dirty for at least `coalesce_window` — see this module's own doc
/// for why the claim itself (not just the lease) is what makes a
/// concurrent re-mark safe. `coalesce_window` is a parameter (production
/// always passes [`COALESCE_WINDOW`], via [`spawn_debounce_flusher`])
/// rather than the constant baked in directly, so a test can pass
/// `Duration::ZERO` and flush immediately instead of sleeping out a real
/// wall-clock window.
///
/// `only_repo` scopes the tick to a single repository. Production always
/// passes `None` (every node flushes the whole queue). Tests that share
/// one database pass `Some(repo_id)` so a concurrently-running test's
/// flush cannot claim and then drop this test's dirty row against a git
/// backend that doesn't hold that repo.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub async fn flush_dirty(pool: &PgPool, deps: &ConformanceDeps, node_id: &str, coalesce_window: Duration, only_repo: Option<RepoId>) {
    let settled_before = chrono::Utc::now() - chrono::Duration::from_std(coalesce_window).unwrap();
    let dirty: Vec<(uuid::Uuid, String, String, chrono::DateTime<chrono::Utc>)> =
        match sqlx::query_as(
            "SELECT repo_id, branch, sha, marked_at FROM architecture_conformance_dirty WHERE marked_at <= $1 AND ($2::uuid IS NULL OR repo_id = $2)",
        )
        .bind(settled_before)
        .bind(only_repo.map(|r| r.as_uuid()))
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!(error = %e, "architecture-conformance debounce flush: failed to list dirty entries, skipping this tick");
                return;
            }
        };

    for (repo_uuid, branch, sha, marked_at) in dirty {
        let repo_id = RepoId::new(repo_uuid);
        // The real claim: only a row whose `marked_at` still matches what
        // was just read is ours to run -- a newer mark (a push that
        // landed after the SELECT above) leaves this DELETE matching
        // nothing, and the fresh mark survives untouched for next tick.
        let claimed: Option<(String,)> = match sqlx::query_as(
            "DELETE FROM architecture_conformance_dirty WHERE repo_id = $1 AND branch = $2 AND marked_at = $3 RETURNING sha",
        )
        .bind(repo_id.as_uuid())
        .bind(&branch)
        .bind(marked_at)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, branch = %branch, "architecture-conformance debounce flush: failed to claim a dirty entry");
                continue;
            }
        };
        let Some((claimed_sha,)) = claimed else {
            continue; // lost the race to a fresher push -- not this tick's job
        };
        debug_assert_eq!(claimed_sha, sha, "the claimed sha should match what was just read, since the claim is scoped to that exact marked_at");

        let Ok(oid) = Oid::new(claimed_sha) else {
            tracing::error!(repo_id = %repo_id, branch = %branch, "architecture-conformance debounce flush: dirty entry has an invalid sha, dropping it");
            continue;
        };
        run_under_lease(pool, deps, node_id, repo_id, &oid, "debounce flush").await;
    }
}

async fn run_under_lease(pool: &PgPool, deps: &ConformanceDeps, node_id: &str, repo_id: RepoId, sha: &Oid, caller: &str) {
    match lease::try_acquire(pool, repo_id.as_uuid(), lease::ARCH_CONFORMANCE, node_id).await {
        Ok(Some(handle)) => {
            if let Err(e) = run_and_publish(deps, repo_id, sha).await {
                tracing::error!(error = %e, repo_id = %repo_id, sha = %sha, caller, "architecture-conformance: run_and_publish failed");
            }
            if let Err(e) = lease::release(pool, &handle).await {
                tracing::error!(error = %e, repo_id = %repo_id, "architecture-conformance: failed to release the lease");
            }
        }
        Ok(None) => {
            // Another node (or the sweep, racing the debounce flush, or
            // vice versa) already holds this repo's lease this tick --
            // dedup, not a problem (`3-C9`).
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, caller, "architecture-conformance: failed to claim the lease");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use async_trait::async_trait;
    use common::Result;
    use metadata::{CheckConclusion, CheckRun, CheckRunRepository, CheckStatus, NewAnnotation, PostgresCheckRunRepository};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    /// The `CheckRunRepository` equivalent of `main.rs`'s own
    /// `spawn_test_node_with_fetch_counter` (P3-7's own precedent for
    /// "count real work externally, don't trust the mechanism's own
    /// bookkeeping") — there is no upstream HTTP call to count here
    /// (unlike a mirror sync), so the observable "one real unit of work
    /// happened" signal is one real write through this trait instead.
    struct CountingCheckRuns {
        inner: Arc<dyn CheckRunRepository>,
        count: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl CheckRunRepository for CountingCheckRuns {
        async fn upsert_check_run(
            &self,
            repo_id: RepoId,
            sha: &Oid,
            context: &str,
            status: CheckStatus,
            conclusion: Option<CheckConclusion>,
            details: serde_json::Value,
            target_url: Option<&str>,
            annotations: &[NewAnnotation],
        ) -> Result<CheckRun> {
            self.count.fetch_add(1, Ordering::SeqCst);
            self.inner.upsert_check_run(repo_id, sha, context, status, conclusion, details, target_url, annotations).await
        }

        async fn list_check_runs(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CheckRun>> {
            self.inner.list_check_runs(repo_id, sha).await
        }

        async fn list_check_runs_by_context_prefix(&self, repo_id: RepoId, prefix: &str) -> Result<Vec<CheckRun>> {
            self.inner.list_check_runs_by_context_prefix(repo_id, prefix).await
        }
    }

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    async fn commit_and_push(work: &std::path::Path, bare_path: &std::path::Path, branch: &str, message: &str) -> String {
        std::fs::write(work.join("marker.txt"), message).unwrap();
        run_git(&["add", "-A"], work).await;
        run_git(&["commit", "-m", message, "--allow-empty"], work).await;
        run_git(&["push", bare_path.to_str().unwrap(), &format!("HEAD:refs/heads/{branch}")], work).await;
        rev_parse(work, "HEAD").await
    }

    /// A real bound repo (a seeded `arch_source` row) with a real bare
    /// git repo and worktree — same shared shape every other module in
    /// this phase's own test suite uses, plus the `CountingCheckRuns`
    /// wrapper and a fixed `node_id` for tests that need their own.
    async fn setup() -> (ConformanceDeps, Arc<AtomicUsize>, RepoId, std::path::PathBuf, std::path::PathBuf) {
        let repo_root = tempfile::tempdir().unwrap();
        let root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root);
        let storage = LocalFilesystemRepositoryStorage::new(&root_path);
        let git_backend: Arc<dyn git::GitBackend> = Arc::new(git::GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(&root_path)));
        let repo_id = RepoId::generate();
        git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = storage.repo_dir(repo_id);

        let pool = test_support::ephemeral_db_pool().await;
        let repo_path = format!("repo-{repo_id}");
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(&repo_path)
            .bind(bare_path.to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();

        let architecture = Arc::new(architecture::ArchitectureStore::new(pool.clone()));
        let yaml = format!("elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/**\"\n");
        let model = architecture::parse(&yaml).unwrap();
        architecture.replace_model(repo_id, None, "seed-sha", &model).await.unwrap();

        let count = Arc::new(AtomicUsize::new(0));
        let check_runs: Arc<dyn CheckRunRepository> = Arc::new(CountingCheckRuns { inner: Arc::new(PostgresCheckRunRepository::new(pool.clone())), count: count.clone() });

        let deps = ConformanceDeps {
            git_backend,
            metadata: Arc::new(metadata::PostgresMetadataRepository::new(pool.clone())),
            architecture,
            code_intel: Arc::new(intelligence::CodeIntelIndex::new(pool.clone())),
            check_runs,
        };

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        (deps, count, repo_id, bare_path, w)
    }

    /// `S-20`/§10.8: three rapid pushes to the same branch, each
    /// replacing the previous mark (`mark_dirty`'s own upsert), collapse
    /// into exactly one real `run_and_publish` call once flushed -- and
    /// that one call is for the *last* sha, not an arbitrary one.
    #[tokio::test]
    async fn a_burst_of_pushes_to_bound_repos_coalesces_into_a_single_conformance_run() {
        let (deps, count, repo_id, bare_path, work) = setup().await;
        let pool = test_support::ephemeral_db_pool().await;

        let _first = commit_and_push(&work, &bare_path, "main", "push 1 of a burst").await;
        mark_dirty(&pool, repo_id, "main", &_first).await.unwrap();
        let _second = commit_and_push(&work, &bare_path, "main", "push 2 of a burst").await;
        mark_dirty(&pool, repo_id, "main", &_second).await.unwrap();
        let last = commit_and_push(&work, &bare_path, "main", "push 3 of a burst, the one that should win").await;
        mark_dirty(&pool, repo_id, "main", &last).await.unwrap();

        flush_dirty(&pool, &deps, "test-node", Duration::ZERO, Some(repo_id)).await;

        assert_eq!(count.load(Ordering::SeqCst), 1, "three rapid pushes to the same branch must coalesce into exactly one real conformance run, not three");
        let published_sha: String = sqlx::query_scalar("SELECT sha FROM mr_status_check WHERE repo_id = $1").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(published_sha, last, "the one real run must be for the burst's *last* sha, not an earlier one that got superseded");
    }

    /// `3-C9`: a push-triggered dirty mark and the scheduled sweep both
    /// targeting the identical `(repo_id, sha)` at the same moment must
    /// still only do the real work once -- the shared `ARCH_CONFORMANCE`
    /// lease is what makes this true, not luck.
    #[tokio::test]
    async fn the_scheduled_sweep_and_the_push_trigger_do_not_double_publish_for_the_same_sha() {
        let (deps, count, repo_id, bare_path, work) = setup().await;
        let pool = test_support::ephemeral_db_pool().await;
        let sha = commit_and_push(&work, &bare_path, "main", "the only real commit").await;
        mark_dirty(&pool, repo_id, "main", &sha).await.unwrap();

        // The sweep independently resolves `main`'s own current tip --
        // the identical sha the dirty mark above already carries.
        tokio::join!(run_once(&pool, &deps, "sweep-node"), flush_dirty(&pool, &deps, "flush-node", Duration::ZERO, Some(repo_id)),);

        assert_eq!(count.load(Ordering::SeqCst), 1, "the sweep and the debounce flush must never both publish for the same sha, got {} real runs", count.load(Ordering::SeqCst));
    }

    /// `3-C10`, a direct copy of `three_concurrent_scheduler_replicas_
    /// sync_a_mirror_exactly_once_per_tick`'s own shape (calibrate real
    /// work isn't needed here, since a `CheckRunRepository` write is
    /// already exactly one countable unit, unlike a mirror's own
    /// multi-request HTTP fetch): three simulated node replicas call
    /// `run_once` for the identical repository at literally the same
    /// moment -- exactly one of them may actually do the real work.
    #[tokio::test]
    async fn three_concurrent_nodes_run_the_conformance_job_exactly_once_per_tick() {
        let (deps, count, _repo_id, bare_path, work) = setup().await;
        let pool = test_support::ephemeral_db_pool().await;
        commit_and_push(&work, &bare_path, "main", "the only real commit").await;

        tokio::join!(run_once(&pool, &deps, "node-a"), run_once(&pool, &deps, "node-b"), run_once(&pool, &deps, "node-c"),);

        assert_eq!(count.load(Ordering::SeqCst), 1, "three concurrent scheduler replicas must run the conformance job exactly once per tick, got {}", count.load(Ordering::SeqCst));
    }
}
