//! Commit/branch indexer (P2-6, `P2-T5, part 1`, `ARCHITECTURE.md` §4.8).
//! Subscribes to `RepositoryUpdated`, walks the new commits a push
//! introduced via `GitBackend::commit_log`, and writes `commit_index`/
//! `branch_metadata` rows — the fourth real adopter of P1-12's
//! `dlq::run_with_dlq`, after `policy_relay`, `audit`, and `webhooks`.
//!
//! **Idempotent by construction, not by a separate claim table.**
//! `commit_log(exclude = old, include = new)` is a deterministic
//! function of the object graph — replaying the identical
//! `RepositoryUpdated` event always computes the identical commit set,
//! and `CommitIndexRepository::upsert_commits`'s `ON CONFLICT DO
//! NOTHING` makes re-inserting it a harmless no-op. This is also what
//! makes the whole read-model rebuildable by replaying `RepositoryUpdated`
//! from the beginning: there is nothing here that depends on having seen
//! an event exactly once.
//!
//! **A ref deletion (`new` is all-zero) has no commits to walk** — the
//! handler skips `commit_log` entirely and, for a branch ref, deletes its
//! `branch_metadata` row instead (a deleted branch has no metadata worth
//! keeping).
//!
//! **`is_default` is resolved for real, per push, via [`is_default_branch`]
//! (NF-15) — not trusted from whatever a prior push last stored.**
//! `GitBackend::resolve_head` answers "what branch does this repo's HEAD
//! actually point to," freshly, every call. **A real bug this closes, not
//! a hypothetical one**: the old code single-row-upserted `is_default` for
//! only the pushed ref, so a push to `main` (default at the time) followed
//! by HEAD moving to `other` followed by a push to `other` left *both*
//! rows `true` — nothing ever revisited `main`'s own row once HEAD moved
//! off it. `CommitIndexRepository::upsert_branch_metadata` now clears any
//! other `true` row in the same transaction as its own upsert, and
//! `db/changelogs/0036-branch-metadata-single-default.sql` backstops the
//! invariant with a partial unique index (`WHERE is_default`) so no future
//! writer can reintroduce it even by accident. `is_default_branch` itself
//! goes further still: it never reads the stored column at all, so it
//! can't drift even in the gap between two pushes.
//!
//! **P2-7: task-reference extraction rides the same pass, for the same
//! commits.** Once a repo's org (if any — an org-less repo has no
//! `task_reference_pattern` to extract with, same "policy needs an org"
//! precedent `branch_protection` already set) resolves its own configured
//! patterns, each new commit's message is scanned (`metadata::extract_references`,
//! pure regex, no I/O) and matches are upserted as `task_reference` rows.
//! `resolve()`'s title fetch, and `transition()` on a commit landing on the
//! default branch, are both best-effort — logged on failure, never turned
//! into a `Retry`/`Poison` outcome, exactly matching this section's own
//! "a tracker outage delays [it], never blocks a push" contract.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use common::{Oid, RepoId};
use git::GitBackend;
use metadata::{CommitIndexRepository, MetadataRepository, NewCommit, TaskReferenceRepository, TaskTrackerConnector};
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const INDEXER_DLQ_TOPIC: &str = "commit-indexer.dlq";
/// `apps/server::check_runs` reported check runs and `metadata::task_tracker`
/// resolve/transition every attempt to move a ticket to. No org-configurable
/// target state exists yet — a real, named follow-up once a second use case
/// needs one.
const DEFAULT_TRANSITION_STATE: &str = "Done";

/// Everything the indexer needs, bundled — `index`'s own parameter list
/// would otherwise be six wide. Constructed once in `main()` from
/// `AppState`'s own fields.
#[derive(Clone)]
pub struct IndexerDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub commit_index: Arc<dyn CommitIndexRepository>,
    pub metadata: Arc<dyn MetadataRepository>,
    pub task_references: Arc<dyn TaskReferenceRepository>,
    pub task_tracker: Arc<dyn TaskTrackerConnector>,
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(brokers: &str, deps: IndexerDeps) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "commit-indexer")
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the commit-indexer consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, INDEXER_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let deps = deps.clone();
            async move { index(&deps, &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

/// NF-15: whether `ref_name` is this repo's *real, current* default
/// branch — always resolved fresh from `GitBackend::resolve_head`, never
/// from the `branch_metadata.is_default` column. The whole point: a
/// stored value can only be as fresh as the last push that happened to
/// touch it, so it can drift the moment HEAD changes with no push
/// involved at all (nothing today changes HEAD out of band, but nothing
/// about this function depends on that staying true) — a value derived
/// here, on every call, cannot drift by construction. This is what the
/// indexer's own write path already computed inline before NF-15;
/// pulled out so `NF-16`'s future read route calls the identical,
/// already-tested logic instead of a second copy.
pub async fn is_default_branch(git_backend: &dyn GitBackend, repo_id: RepoId, ref_name: &str) -> common::Result<bool> {
    match git_backend.resolve_head(repo_id).await? {
        Some(head_branch) => Ok(ref_name == format!("refs/heads/{head_branch}")),
        None => Ok(false),
    }
}

async fn index(deps: &IndexerDeps, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);
    let is_branch = event.r#ref.starts_with("refs/heads/");

    if is_deletion(&event.new) {
        if is_branch {
            if let Err(e) = deps.commit_index.delete_branch_metadata(repo_id, &event.r#ref).await {
                return HandlerOutcome::Retry(format!("failed to delete branch_metadata for {}: {e}", event.r#ref));
            }
        }
        return HandlerOutcome::Handled;
    }

    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };
    let exclude = if is_deletion(&event.old) { None } else { Oid::new(event.old.clone()).ok() };

    let commits = match deps.git_backend.commit_log(repo_id, exclude, new_oid).await {
        Ok(commits) => commits,
        Err(e) => return HandlerOutcome::Retry(format!("commit_log failed for repo {repo_id}: {e}")),
    };

    let new_commits: Vec<NewCommit> = commits
        .into_iter()
        .map(|c| NewCommit {
            sha: c.oid,
            parents: c.parents,
            author_name: c.author.name,
            author_email: c.author.email,
            author_time: c.author_time,
            committer_name: c.committer.name,
            committer_email: c.committer.email,
            committer_time: c.committer_time,
            message: c.message,
        })
        .collect();

    if let Err(e) = deps.commit_index.upsert_commits(repo_id, &new_commits).await {
        return HandlerOutcome::Retry(format!("failed to upsert commits for repo {repo_id}: {e}"));
    }

    let mut is_default = false;
    if is_branch {
        is_default = match is_default_branch(deps.git_backend.as_ref(), repo_id, &event.r#ref).await {
            Ok(is_default) => is_default,
            Err(e) => return HandlerOutcome::Retry(format!("resolve_head failed for repo {repo_id}: {e}")),
        };
        if let Err(e) = deps.commit_index.upsert_branch_metadata(repo_id, &event.r#ref, is_default).await {
            return HandlerOutcome::Retry(format!("failed to upsert branch_metadata for {}: {e}", event.r#ref));
        }
    }

    extract_and_resolve_task_references(deps, repo_id, &new_commits, is_default).await;

    HandlerOutcome::Handled
}

/// P2-7: org-configured task-reference extraction, riding the same commits
/// this same push already indexed. Never returns a `Retry`/`Poison` outcome
/// of its own — every failure past "the org's own patterns couldn't be
/// listed" is logged and swallowed, matching `ARCHITECTURE.md` §4.8's own
/// words: a tracker outage "never blocks a push or a merge," and by
/// extension never blocks indexing either.
async fn extract_and_resolve_task_references(deps: &IndexerDeps, repo_id: RepoId, commits: &[NewCommit], landed_on_default_branch: bool) {
    let org_id = match deps.metadata.get_repository(repo_id).await {
        Ok(repository) => repository.org_id,
        Err(e) => {
            tracing::warn!(error = %e, repo_id = %repo_id, "task-reference extraction: failed to resolve the repository's own org, skipping");
            return;
        }
    };
    let Some(org_id) = org_id else {
        // Org-less repos have no task_reference_pattern to extract with --
        // the same "policy needs an org to attach to" precedent
        // branch_protection already established, not a new rule invented
        // here.
        return;
    };

    let patterns = match deps.task_references.list_patterns(org_id).await {
        Ok(patterns) => patterns,
        Err(e) => {
            tracing::warn!(error = %e, org_id = %org_id, "task-reference extraction: failed to list patterns, skipping");
            return;
        }
    };
    if patterns.is_empty() {
        return;
    }

    for commit in commits {
        for (tracker_name, reference_text) in metadata::extract_references(&patterns, &commit.message) {
            if let Err(e) = deps.task_references.upsert_reference(Uuid::new_v4(), repo_id, &commit.sha, &reference_text, &tracker_name).await {
                tracing::warn!(error = %e, repo_id = %repo_id, sha = %commit.sha, reference = %reference_text, "failed to record a task reference");
                continue;
            }

            // Best-effort from here on, per this module's own doc.
            match deps.task_tracker.resolve(&reference_text).await {
                Ok(Some(title)) => {
                    if let Err(e) = deps.task_references.set_resolved_title(repo_id, &commit.sha, &reference_text, &title).await {
                        tracing::warn!(error = %e, reference = %reference_text, "failed to store a resolved task-reference title");
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, reference = %reference_text, "task tracker resolve() failed (best-effort, not retried)"),
            }

            if landed_on_default_branch {
                if let Err(e) = deps.task_tracker.transition(&reference_text, DEFAULT_TRANSITION_STATE).await {
                    tracing::warn!(error = %e, reference = %reference_text, "task tracker transition() failed (best-effort, not retried)");
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use common::RepoId;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A `TaskTrackerConnector` that must never be called — every test in
    /// this module (except the P2-7 ones below, which build their own
    /// fixture) uses an org-less repo (no `task_reference_pattern` can
    /// apply to one), so extraction should always no-op before this is
    /// ever reached. Panics loudly if it's wrong about that.
    struct UnreachableTaskTracker;
    #[async_trait::async_trait]
    impl metadata::TaskTrackerConnector for UnreachableTaskTracker {
        async fn resolve(&self, reference: &str) -> common::Result<Option<String>> {
            panic!("resolve() should never be called for an org-less repo, got reference {reference:?}");
        }
        async fn transition(&self, reference: &str, to_state: &str) -> common::Result<()> {
            panic!("transition() should never be called for an org-less repo, got reference {reference:?} -> {to_state:?}");
        }
    }

    /// A real bare repo (`GitBinaryBackend`), a real Postgres pool, and
    /// three commits pushed for real -- shared setup for every test
    /// below, so each one only has to describe what it's proving.
    async fn setup() -> (IndexerDeps, RepoId, String, String, String) {
        let repo_root = tempfile::tempdir().unwrap();
        let root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root); // outlives this fn; every test below needs the repo on disk for its own lifetime
        let storage = LocalFilesystemRepositoryStorage::new(&root_path);
        let git_backend: Arc<dyn GitBackend> = Arc::new(git::GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(&root_path)));
        let repo_id = RepoId::generate();
        git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = storage.repo_dir(repo_id);

        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(bare_path.to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();
        let commit_index: Arc<dyn CommitIndexRepository> = Arc::new(metadata::PostgresCommitIndexRepository::new(pool.clone()));
        let metadata_repo: Arc<dyn MetadataRepository> = Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let task_references: Arc<dyn TaskReferenceRepository> = Arc::new(metadata::PostgresTaskReferenceRepository::new(pool));

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::write(w.join("f.txt"), b"two\n").unwrap();
        run_git(&["commit", "-am", "c2"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let deps = IndexerDeps { git_backend, commit_index, metadata: metadata_repo, task_references, task_tracker: Arc::new(UnreachableTaskTracker) };
        (deps, repo_id, c1, c2, "refs/heads/main".to_string())
    }

    #[tokio::test]
    async fn indexing_a_real_push_writes_real_commit_and_branch_rows() {
        let (deps, repo_id, c1, c2, ref_name) = setup().await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c1.clone(), new: c2.clone() };
        let outcome = index(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let indexed = deps.commit_index.get_commit(repo_id, &Oid::new(c2.clone()).unwrap()).await.unwrap().unwrap();
        assert_eq!(indexed.message.trim(), "c2");
        assert_eq!(indexed.parents, vec![Oid::new(c1.clone()).unwrap()]);

        let branch = deps.commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().unwrap();
        assert!(branch.is_default, "refs/heads/main should be resolved as the real default branch");
    }

    #[tokio::test]
    async fn indexing_the_same_event_twice_is_idempotent() {
        let (deps, repo_id, c1, c2, ref_name) = setup().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name, old: c1, new: c2.clone() };
        let payload = serde_json::to_vec(&event).unwrap();

        index(&deps, &payload).await;
        index(&deps, &payload).await;
        index(&deps, &payload).await;

        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM commit_index WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&test_support::ephemeral_db_pool().await)
            .await
            .unwrap();
        // `old = c1` excludes c1's own history from the walk -- a real
        // RepositoryUpdated event only ever reports what *this* push
        // introduced (c2 alone), the same way a real pre-receive/
        // post-receive pair only ever sees one push's own ref delta.
        assert_eq!(count, 1, "the same one-commit delta processed three times should still index exactly one commit");
    }

    /// The task's own DoD: "replay-from-RepositoryUpdated rebuilds
    /// identical state to a pre-drop snapshot." Indexes a real push,
    /// snapshots the resulting rows, wipes both tables (simulating a
    /// dropped read-model), replays the *same* recorded event, and
    /// confirms the rebuilt state matches exactly.
    #[tokio::test]
    async fn replaying_repository_updated_rebuilds_identical_state_after_a_simulated_drop() {
        let (deps, repo_id, c1, c2, ref_name) = setup().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c1, new: c2.clone() };
        let payload = serde_json::to_vec(&event).unwrap();

        index(&deps, &payload).await;
        let before = deps.commit_index.get_commit(repo_id, &Oid::new(c2.clone()).unwrap()).await.unwrap().unwrap();
        let before_branch = deps.commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().unwrap();

        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("DELETE FROM commit_index WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("DELETE FROM branch_metadata WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        assert!(deps.commit_index.get_commit(repo_id, &Oid::new(c2.clone()).unwrap()).await.unwrap().is_none(), "the drop should be real, not a no-op");

        index(&deps, &payload).await;
        let after = deps.commit_index.get_commit(repo_id, &Oid::new(c2).unwrap()).await.unwrap().unwrap();
        let after_branch = deps.commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().unwrap();

        assert_eq!(before, after, "replaying the same event after a drop should rebuild byte-identical state");
        assert_eq!(before_branch, after_branch);
    }

    #[tokio::test]
    async fn a_branch_deletion_removes_its_branch_metadata_without_touching_commits() {
        let (deps, repo_id, c1, c2, ref_name) = setup().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c1, new: c2.clone() };
        index(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(deps.commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().is_some());

        let deletion = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c2.clone(), new: "0".repeat(40) };
        let outcome = index(&deps, &serde_json::to_vec(&deletion).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(deps.commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().is_none(), "a deleted branch's metadata should be gone");
        assert!(deps.commit_index.get_commit(repo_id, &Oid::new(c2).unwrap()).await.unwrap().is_some(), "deleting the branch must not un-index its commits -- other branches or history may still reference them");
    }

    /// NF-15's own named regression, reproduced exactly: `main` is pushed
    /// while it's the real default (its `branch_metadata` row stored
    /// `true`); HEAD then moves to a brand-new branch `other` entirely
    /// out of band, **before `other` is ever pushed** (the DoD's own
    /// red-first scenario, "change HEAD without pushing that branch") --
    /// `is_default_branch` (NF-15's read-time-derived answer) already
    /// reflects this correctly with zero pushes involved in the change
    /// itself, exactly the "can't drift by construction" property the
    /// stored column never had. Only *then* is `other` pushed for real:
    /// before this fix, that push touched only `other`'s own row,
    /// leaving `main`'s `true` stuck forever -- both rows `true` at
    /// once, the actual "two simultaneous defaults" bug.
    #[tokio::test]
    async fn a_push_to_a_new_default_clears_the_stale_default_left_on_the_old_one() {
        let repo_root = tempfile::tempdir().unwrap();
        let root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root);
        let storage = LocalFilesystemRepositoryStorage::new(&root_path);
        let git_backend: Arc<dyn GitBackend> = Arc::new(git::GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(&root_path)));
        let repo_id = RepoId::generate();
        git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = storage.repo_dir(repo_id);

        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(bare_path.to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();
        let commit_index: Arc<dyn CommitIndexRepository> = Arc::new(metadata::PostgresCommitIndexRepository::new(pool.clone()));
        let metadata_repo: Arc<dyn MetadataRepository> = Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let task_references: Arc<dyn TaskReferenceRepository> = Arc::new(metadata::PostgresTaskReferenceRepository::new(pool));
        let deps = IndexerDeps { git_backend, commit_index, metadata: metadata_repo, task_references, task_tracker: Arc::new(UnreachableTaskTracker) };

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let main_c1 = rev_parse(w, "main").await;

        let zero = "0".repeat(40);
        let main_event =
            RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: zero.clone(), new: main_c1.clone() };
        let outcome = index(&deps, &serde_json::to_vec(&main_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");
        assert!(
            deps.commit_index.get_branch_metadata(repo_id, "refs/heads/main").await.unwrap().unwrap().is_default,
            "main should be the real default right after its own push"
        );

        // HEAD moves to `other`, entirely out of band -- `other` doesn't
        // even exist as a ref in the bare repo yet, so this is genuinely
        // "change HEAD without pushing that branch." `resolve_head`'s own
        // established contract (a real prior bugfix, 2026-08-14) reports
        // an unborn HEAD as `None`, not as its nominal target -- so the
        // honest answer here is "no default at all yet," not "other is
        // already default." The point being proven is still made: main's
        // own stale `true` must not survive HEAD moving off it, with zero
        // pushes involved in that move at all.
        run_git(&["symbolic-ref", "HEAD", "refs/heads/other"], &bare_path).await;
        assert!(
            !is_default_branch(deps.git_backend.as_ref(), repo_id, "refs/heads/main").await.unwrap(),
            "main is no longer the real default the moment HEAD moves -- true even before anything is pushed, \
             the whole point of never trusting the stored column"
        );
        assert!(
            !is_default_branch(deps.git_backend.as_ref(), repo_id, "refs/heads/other").await.unwrap(),
            "other has no commits yet -- an unborn HEAD target is honestly \"no default yet,\" not a phantom default"
        );

        // Now `other` is pushed for real -- the exact push that used to
        // leave `main`'s own row stuck stale `true` forever, since only
        // `other`'s row was ever touched.
        run_git(&["checkout", "-b", "other"], w).await;
        std::fs::write(w.join("f.txt"), b"two\n").unwrap();
        run_git(&["commit", "-am", "c2"], w).await;
        let other_c1 = rev_parse(w, "other").await;
        run_git(&["push", bare_path.to_str().unwrap(), "other"], w).await;
        let other_event =
            RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/other".to_string(), old: zero, new: other_c1 };
        let outcome = index(&deps, &serde_json::to_vec(&other_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let main_row = deps.commit_index.get_branch_metadata(repo_id, "refs/heads/main").await.unwrap().unwrap();
        let other_row = deps.commit_index.get_branch_metadata(repo_id, "refs/heads/other").await.unwrap().unwrap();
        assert!(
            !main_row.is_default,
            "main's stale `true` must be cleared once a different ref becomes the real default -- \
             the exact two-simultaneous-defaults bug this task closes"
        );
        assert!(other_row.is_default, "other should now be the stored default");
    }

    #[tokio::test]
    async fn a_malformed_payload_is_a_poison_message_not_a_retry() {
        let (deps, ..) = setup().await;
        let outcome = index(&deps, b"not json").await;
        assert!(matches!(outcome, HandlerOutcome::Poison(_)), "got {outcome:?}");
    }

    // **Deliberately no "publish to the real broker, let `spawn_consumer`
    // itself pick it up" test, unlike `webhooks`/`audit`'s own consumer
    // tests.** Tried it first; it isn't reliable here for a reason
    // specific to this consumer, not a shortcut: `spawn_consumer` uses a
    // brand-new consumer group ("commit-indexer") with `auto.offset.
    // reset=earliest` (the correct choice for a real deployment -- a
    // freshly started indexer must backfill the whole history, not skip
    // to "now"), and this dev Kafka's `repository-updated` topic already
    // carries every `RepositoryUpdated` this entire session's other
    // tests have ever published. Unlike `webhooks::deliver` (a config
    // lookup that returns instantly "no webhooks, Handled" for an
    // irrelevant historical repo, never touching git), this consumer's
    // handler calls `GitBackend::commit_log` for *every* message,
    // including ones naming long-deleted temp-dir repos from earlier
    // test runs -- each a real, slow failure this consumer correctly
    // retries. Working through that real backlog before ever reaching a
    // freshly published message is not something a fast, deterministic
    // test should wait out. The `index()` function above is exercised
    // directly and thoroughly instead (5 tests, all real git + real
    // Postgres) -- what a broker-level test would add on top is only
    // "the subscribe/`run_with_dlq` wiring is correct," architecturally
    // identical, already-proven code shared with the three existing
    // adopters.

    // ------------------------------------------------------------------
    // P2-7: task-reference extraction riding this same pass.
    // ------------------------------------------------------------------

    /// Records every call it actually receives, and returns a
    /// caller-seeded title for `resolve()` -- a real double proving what
    /// got called, not just that nothing panicked.
    #[derive(Default)]
    struct RecordingTaskTracker {
        titles: std::collections::HashMap<String, String>,
        resolved: std::sync::Mutex<Vec<String>>,
        transitioned: std::sync::Mutex<Vec<(String, String)>>,
    }
    #[async_trait::async_trait]
    impl metadata::TaskTrackerConnector for RecordingTaskTracker {
        async fn resolve(&self, reference: &str) -> common::Result<Option<String>> {
            self.resolved.lock().unwrap().push(reference.to_string());
            Ok(self.titles.get(reference).cloned())
        }
        async fn transition(&self, reference: &str, to_state: &str) -> common::Result<()> {
            self.transitioned.lock().unwrap().push((reference.to_string(), to_state.to_string()));
            Ok(())
        }
    }

    /// Same shape as `setup()`, but the repo is org-owned and that org has
    /// a real `task_reference_pattern` -- the precondition
    /// `extract_and_resolve_task_references` needs before it does
    /// anything at all (an org-less repo, `setup()`'s own fixture, always
    /// no-ops here, already proven by the five tests above using
    /// `UnreachableTaskTracker`). `c1`'s own message deliberately also
    /// carries a reference (`ACME-999`), so a test that only walks from
    /// the beginning up to `c1` (a fresh branch push) still has something
    /// real to extract.
    async fn setup_with_org_and_pattern() -> (IndexerDeps, RepoId, String, String, String, Arc<RecordingTaskTracker>) {
        let repo_root = tempfile::tempdir().unwrap();
        let root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root);
        let storage = LocalFilesystemRepositoryStorage::new(&root_path);
        let git_backend: Arc<dyn GitBackend> = Arc::new(git::GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(&root_path)));
        let repo_id = RepoId::generate();
        git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = storage.repo_dir(repo_id);

        let pool = test_support::ephemeral_db_pool().await;
        let org_id = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path) VALUES ($1, 'Test', $2, $2::ltree)")
            .bind(org_id)
            .bind(format!("org{}", org_id.simple()))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO repository (id, org_id, path, disk_path) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid())
            .bind(org_id)
            .bind(format!("repo-{repo_id}"))
            .bind(bare_path.to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();

        let commit_index: Arc<dyn CommitIndexRepository> = Arc::new(metadata::PostgresCommitIndexRepository::new(pool.clone()));
        let metadata_repo: Arc<dyn MetadataRepository> = Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let task_references: Arc<dyn TaskReferenceRepository> = Arc::new(metadata::PostgresTaskReferenceRepository::new(pool));
        task_references.create_pattern(uuid::Uuid::new_v4(), org_id, "jira", r"[A-Z]+-[0-9]+", None).await.unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(w.join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "Initial commit, touches ACME-999"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        std::fs::write(w.join("f.txt"), b"two\n").unwrap();
        run_git(&["commit", "-am", "Fixes ACME-123 for real this time"], w).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let tracker = Arc::new(RecordingTaskTracker { titles: std::collections::HashMap::from([("ACME-123".to_string(), "Fix the thing".to_string())]), ..Default::default() });
        let deps = IndexerDeps { git_backend, commit_index, metadata: metadata_repo, task_references, task_tracker: tracker.clone() };
        (deps, repo_id, c1, c2, "refs/heads/main".to_string(), tracker)
    }

    #[tokio::test]
    async fn a_real_push_with_a_task_reference_writes_a_real_resolved_row() {
        let (deps, repo_id, c1, c2, ref_name, _tracker) = setup_with_org_and_pattern().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name, old: c1, new: c2.clone() };
        let outcome = index(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let refs = deps.task_references.list_references(repo_id, &Oid::new(c2).unwrap()).await.unwrap();
        assert_eq!(refs.len(), 1, "got {refs:?}");
        assert_eq!(refs[0].reference_text, "ACME-123");
        assert_eq!(refs[0].tracker_name, "jira");
        assert_eq!(refs[0].resolved_title.as_deref(), Some("Fix the thing"), "resolve() should have titled this reference for real, not left it NULL");
    }

    #[tokio::test]
    async fn a_commit_landing_on_the_default_branch_really_calls_transition() {
        let (deps, repo_id, c1, c2, ref_name, tracker) = setup_with_org_and_pattern().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name, old: c1, new: c2 };
        index(&deps, &serde_json::to_vec(&event).unwrap()).await;

        let transitioned = tracker.transitioned.lock().unwrap().clone();
        assert_eq!(transitioned, vec![("ACME-123".to_string(), "Done".to_string())], "a commit landing on refs/heads/main (the real default branch) should really transition its referenced ticket");
    }

    #[tokio::test]
    async fn a_commit_on_a_non_default_branch_never_calls_transition() {
        let (deps, repo_id, c1, _c2, _ref_name, tracker) = setup_with_org_and_pattern().await;

        // `refs/heads/feature`, pointed at c1's own oid -- a real ref this
        // repo never had HEAD set to, so `resolve_head` (and so
        // `is_default`) is false for it, the same real check every other
        // test in this module relies on for `refs/heads/main`.
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/feature".to_string(), old: "0".repeat(40), new: c1 };
        index(&deps, &serde_json::to_vec(&event).unwrap()).await;

        assert!(tracker.transitioned.lock().unwrap().is_empty(), "pushing to a non-default branch must never transition a ticket");
        assert!(!tracker.resolved.lock().unwrap().is_empty(), "resolve() should still run on a non-default branch -- only transition() is gated on landing on the default branch");
    }
}
