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
//! **`is_default` is resolved for real, per push, not left `false`.**
//! `GitBackend::resolve_head` answers "what branch does this repo's HEAD
//! actually point to" — the same real check every push to a branch ref
//! re-runs, so a repository's default branch changing (a feature no
//! route exposes yet, but the read-model doesn't need to know that) would
//! self-correct on the next push to either the old or new default.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use common::{Oid, RepoId};
use git::GitBackend;
use metadata::{CommitIndexRepository, NewCommit};
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const INDEXER_DLQ_TOPIC: &str = "commit-indexer.dlq";

pub fn spawn_consumer(brokers: &str, git_backend: Arc<dyn GitBackend>, commit_index: Arc<dyn CommitIndexRepository>) -> tokio::task::JoinHandle<()> {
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
            let git_backend = git_backend.clone();
            let commit_index = commit_index.clone();
            async move { index(&git_backend, &commit_index, &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

async fn index(git_backend: &Arc<dyn GitBackend>, commit_index: &Arc<dyn CommitIndexRepository>, payload: &[u8]) -> HandlerOutcome {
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
            if let Err(e) = commit_index.delete_branch_metadata(repo_id, &event.r#ref).await {
                return HandlerOutcome::Retry(format!("failed to delete branch_metadata for {}: {e}", event.r#ref));
            }
        }
        return HandlerOutcome::Handled;
    }

    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };
    let exclude = if is_deletion(&event.old) { None } else { Oid::new(event.old.clone()).ok() };

    let commits = match git_backend.commit_log(repo_id, exclude, new_oid).await {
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

    if let Err(e) = commit_index.upsert_commits(repo_id, &new_commits).await {
        return HandlerOutcome::Retry(format!("failed to upsert commits for repo {repo_id}: {e}"));
    }

    if is_branch {
        let is_default = match git_backend.resolve_head(repo_id).await {
            Ok(Some(head_branch)) => event.r#ref == format!("refs/heads/{head_branch}"),
            Ok(None) => false,
            Err(e) => return HandlerOutcome::Retry(format!("resolve_head failed for repo {repo_id}: {e}")),
        };
        if let Err(e) = commit_index.upsert_branch_metadata(repo_id, &event.r#ref, is_default).await {
            return HandlerOutcome::Retry(format!("failed to upsert branch_metadata for {}: {e}", event.r#ref));
        }
    }

    HandlerOutcome::Handled
}

#[cfg(test)]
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

    /// A real bare repo (`GitBinaryBackend`), a real Postgres pool, and
    /// three commits pushed for real -- shared setup for every test
    /// below, so each one only has to describe what it's proving.
    async fn setup() -> (Arc<dyn GitBackend>, Arc<dyn CommitIndexRepository>, RepoId, String, String, String) {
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
        let commit_index: Arc<dyn CommitIndexRepository> = Arc::new(metadata::PostgresCommitIndexRepository::new(pool));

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

        (git_backend, commit_index, repo_id, c1, c2, "refs/heads/main".to_string())
    }

    #[tokio::test]
    async fn indexing_a_real_push_writes_real_commit_and_branch_rows() {
        let (git_backend, commit_index, repo_id, c1, c2, ref_name) = setup().await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c1.clone(), new: c2.clone() };
        let outcome = index(&git_backend, &commit_index, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let indexed = commit_index.get_commit(repo_id, &Oid::new(c2.clone()).unwrap()).await.unwrap().unwrap();
        assert_eq!(indexed.message.trim(), "c2");
        assert_eq!(indexed.parents, vec![Oid::new(c1.clone()).unwrap()]);

        let branch = commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().unwrap();
        assert!(branch.is_default, "refs/heads/main should be resolved as the real default branch");
    }

    #[tokio::test]
    async fn indexing_the_same_event_twice_is_idempotent() {
        let (git_backend, commit_index, repo_id, c1, c2, ref_name) = setup().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name, old: c1, new: c2.clone() };
        let payload = serde_json::to_vec(&event).unwrap();

        index(&git_backend, &commit_index, &payload).await;
        index(&git_backend, &commit_index, &payload).await;
        index(&git_backend, &commit_index, &payload).await;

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
        let (git_backend, commit_index, repo_id, c1, c2, ref_name) = setup().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c1, new: c2.clone() };
        let payload = serde_json::to_vec(&event).unwrap();

        index(&git_backend, &commit_index, &payload).await;
        let before = commit_index.get_commit(repo_id, &Oid::new(c2.clone()).unwrap()).await.unwrap().unwrap();
        let before_branch = commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().unwrap();

        let pool = test_support::ephemeral_db_pool().await;
        sqlx::query("DELETE FROM commit_index WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("DELETE FROM branch_metadata WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        assert!(commit_index.get_commit(repo_id, &Oid::new(c2.clone()).unwrap()).await.unwrap().is_none(), "the drop should be real, not a no-op");

        index(&git_backend, &commit_index, &payload).await;
        let after = commit_index.get_commit(repo_id, &Oid::new(c2).unwrap()).await.unwrap().unwrap();
        let after_branch = commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().unwrap();

        assert_eq!(before, after, "replaying the same event after a drop should rebuild byte-identical state");
        assert_eq!(before_branch, after_branch);
    }

    #[tokio::test]
    async fn a_branch_deletion_removes_its_branch_metadata_without_touching_commits() {
        let (git_backend, commit_index, repo_id, c1, c2, ref_name) = setup().await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c1, new: c2.clone() };
        index(&git_backend, &commit_index, &serde_json::to_vec(&event).unwrap()).await;
        assert!(commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().is_some());

        let deletion = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: ref_name.clone(), old: c2.clone(), new: "0".repeat(40) };
        let outcome = index(&git_backend, &commit_index, &serde_json::to_vec(&deletion).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(commit_index.get_branch_metadata(repo_id, &ref_name).await.unwrap().is_none(), "a deleted branch's metadata should be gone");
        assert!(commit_index.get_commit(repo_id, &Oid::new(c2).unwrap()).await.unwrap().is_some(), "deleting the branch must not un-index its commits -- other branches or history may still reference them");
    }

    #[tokio::test]
    async fn a_malformed_payload_is_a_poison_message_not_a_retry() {
        let (git_backend, commit_index, ..) = setup().await;
        let outcome = index(&git_backend, &commit_index, b"not json").await;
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
}
