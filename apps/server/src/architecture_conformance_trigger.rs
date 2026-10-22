//! Push trigger for `architecture/conformance` (task 8d-4d, plan §8.9:
//! "push in any bound repo + schedule"). Subscribes to
//! `RepositoryUpdated` — the same event `architecture_import.rs`
//! consumes — and marks the pushed `(repo_id, branch)` dirty
//! (`architecture_conformance_scheduler::mark_dirty`, `8d-4e`) rather
//! than calling `run_and_publish` directly. A separate consumer (own
//! `group.id`, own DLQ topic), the same "own pass, not a second step
//! riding `indexer`'s own loop" reasoning `architecture_import.rs`'s own
//! doc already gives for itself.
//!
//! **Marks dirty instead of running directly, so a burst of pushes
//! coalesces (`8d-4e`, plan §10.8/`S-20`) rather than each one paying
//! its own full evaluation.** This module's own job stays exactly "is
//! this push worth ever checking" (the two filters below); *when* the
//! actual check runs, and how many real pushes it collapses, is
//! `architecture_conformance_scheduler`'s own concern.
//!
//! **Unlike `architecture_import.rs`, this reacts to a push on *any*
//! branch, not just the default one** — plan §4/§8.9's own reasoning:
//! "без [push-триггера] находка приходит после слияния, а блокировать
//! уже нечего" (without it, the finding arrives after the merge, with
//! nothing left to block). Checking only the default branch would defeat
//! the entire point of a pre-merge signal.
//!
//! **"Bound repo," precisely: a repo with a real `arch_source` row.**
//! `ArchitectureStore::get_model`'s own `Some`/`None` already draws this
//! line (`Some` even for a permanently-broken first import — the same
//! "declared, not necessarily healthy" reading `8d-4b`'s own
//! `list_repos_with_model` uses). A repo that has never declared
//! `architecture.yaml` at all has nothing this check could ever say, so
//! this consumer skips it outright rather than publishing an empty
//! `Success` check run on every push to every repository on the whole
//! platform — real, deliberate noise control, not a shortcut.
//!
//! **A second filter, beyond "is this repo bound": the pushed branch
//! must be the default branch, or have a currently open MR.** A
//! conformance check on some ephemeral personal branch nobody has
//! opened for review yet has no real audience — the same "a check run
//! needs somewhere a human will actually see it" reasoning behind
//! `verify_trigger.rs`'s own draft-skipping, applied here to "no MR
//! yet" instead of "still a draft." `find_open_by_source` (`8d-4b`) is
//! how this consumer answers "does this branch have one."
//!
//! **Publishing always targets `(repo_id, event.new)` directly — no
//! separate "resolve the MR's head" step.** `check_runs` are already
//! keyed by `(repo_id, sha)`, and `merge_requests.rs`'s own merge-gate
//! read (`list_check_runs(mr.source_repo_id, &source_tip)`) already
//! looks up exactly the pushed repo and its current source tip — so the
//! pushed event's own `new` sha *is* "the MR's own head" whenever the
//! pushed branch is a same-repo MR's source branch. Nothing here needs
//! to special-case that; `find_open_by_source` only ever gates whether
//! to run at all, never *what* to publish against.

use crate::architecture_conformance::ConformanceDeps;
use crate::architecture_conformance_scheduler::mark_dirty;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use common::RepoId;
use metadata::MergeRequestRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const CONFORMANCE_TRIGGER_DLQ_TOPIC: &str = "architecture-conformance-trigger.dlq";

pub fn spawn_consumer(brokers: &str, pool: PgPool, deps: ConformanceDeps, merge_requests: Arc<dyn MergeRequestRepository>) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_group_id(brokers, "architecture-conformance-trigger", pool, deps, merge_requests)
}

/// Split out from [`spawn_consumer`] for the same reason
/// `architecture_import.rs::spawn_consumer_with_group_id` already gives
/// its own identical split — an explicit `group_id` lets a test run
/// several independent consumer instances against one broker without
/// stealing each other's messages.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer_with_group_id(brokers: &str, group_id: &str, pool: PgPool, deps: ConformanceDeps, merge_requests: Arc<dyn MergeRequestRepository>) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the architecture-conformance-trigger consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, CONFORMANCE_TRIGGER_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let pool = pool.clone();
            let deps = deps.clone();
            let merge_requests = merge_requests.clone();
            async move { handle(&pool, &deps, merge_requests.as_ref(), &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

pub(crate) async fn handle(pool: &PgPool, deps: &ConformanceDeps, merge_requests: &dyn MergeRequestRepository, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    let Some(branch) = event.r#ref.strip_prefix("refs/heads/") else {
        return HandlerOutcome::Handled; // tags and everything else never trigger a conformance check
    };
    if is_deletion(&event.new) {
        return HandlerOutcome::Handled;
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);

    match deps.architecture.get_model(repo_id).await {
        Ok(None) => return HandlerOutcome::Handled, // not a bound repo -- see this module's own doc
        Ok(Some(_)) => {}
        Err(e) => return HandlerOutcome::Retry(format!("failed to check whether repo {repo_id} is bound to an architecture model: {e}")),
    }

    let has_audience = match is_default_branch(deps.git_backend.as_ref(), repo_id, &event.r#ref).await {
        Ok(true) => true,
        Ok(false) => match merge_requests.find_open_by_source(repo_id, branch).await {
            Ok(open_mrs) => !open_mrs.is_empty(),
            Err(e) => return HandlerOutcome::Retry(format!("failed to look up open MRs sourced from {branch:?} in repo {repo_id}: {e}")),
        },
        Err(e) => return HandlerOutcome::Retry(format!("failed to resolve the default branch for repo {repo_id}: {e}")),
    };
    if !has_audience {
        return HandlerOutcome::Handled; // no default-branch and no open MR -- see this module's own doc
    }

    match mark_dirty(pool, repo_id, branch, &event.new).await {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to mark repo {repo_id} branch {branch:?} dirty for architecture conformance: {e}")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use crate::architecture_conformance::CONFORMANCE_CHECK_CONTEXT;
    use metadata::{PostgresCheckRunRepository, PostgresMergeRequestRepository};
    use std::time::Duration;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    async fn commit_and_push(work: &std::path::Path, bare_path: &std::path::Path, branch: &str, content: Option<&str>, message: &str) -> String {
        let file = work.join("architecture.yaml");
        match content {
            Some(c) => std::fs::write(&file, c).unwrap(),
            None => {
                if file.exists() {
                    std::fs::remove_file(&file).unwrap();
                }
            }
        }
        run_git(&["add", "-A"], work).await;
        run_git(&["commit", "-m", message, "--allow-empty"], work).await;
        run_git(&["push", bare_path.to_str().unwrap(), &format!("HEAD:refs/heads/{branch}")], work).await;
        rev_parse(work, "HEAD").await
    }

    /// Same shared-setup shape `architecture_conformance.rs`'s own tests
    /// use, plus a real `MergeRequestRepository` this module's own
    /// filter needs. Also seeds a real `arch_source` row up front (via
    /// `replace_model` directly) -- every test here is about the *push
    /// trigger's own filtering*, not about model parsing, so every test
    /// starts from "this repo is already bound."
    async fn setup() -> (ConformanceDeps, Arc<dyn MergeRequestRepository>, RepoId, String, std::path::PathBuf, std::path::PathBuf) {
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

        let deps = ConformanceDeps {
            git_backend,
            metadata: Arc::new(metadata::PostgresMetadataRepository::new(pool.clone())),
            architecture,
            code_intel: Arc::new(intelligence::CodeIntelIndex::new(pool.clone())),
            check_runs: Arc::new(PostgresCheckRunRepository::new(pool.clone())),
        };
        let merge_requests: Arc<dyn MergeRequestRepository> = Arc::new(PostgresMergeRequestRepository::new(pool));

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        (deps, merge_requests, repo_id, repo_path, bare_path, w)
    }

    async fn check_run_exists(pool: &sqlx::PgPool, repo_id: RepoId, sha: &str) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = $3")
            .bind(repo_id.as_uuid())
            .bind(sha)
            .bind(CONFORMANCE_CHECK_CONTEXT)
            .fetch_one(pool)
            .await
            .unwrap()
            > 0
    }

    async fn dirty_row_exists(pool: &sqlx::PgPool, repo_id: RepoId, branch: &str) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM architecture_conformance_dirty WHERE repo_id = $1 AND branch = $2")
            .bind(repo_id.as_uuid())
            .bind(branch)
            .fetch_one(pool)
            .await
            .unwrap()
            > 0
    }

    /// `8d-4e`'s own contract: `handle` never publishes a check run
    /// itself any more, only marks dirty — every "must produce a check
    /// run" assertion below flushes with `Duration::ZERO` first (the
    /// same coalescing mechanism a real deploy uses, minus the real
    /// wall-clock wait) so this module's own filters stay the thing
    /// under test, not the debounce window's timing.
    async fn handle_and_flush(pool: &sqlx::PgPool, deps: &ConformanceDeps, merge_requests: &dyn MergeRequestRepository, event: &RepositoryUpdated) -> HandlerOutcome {
        let outcome = handle(pool, deps, merge_requests, &serde_json::to_vec(event).unwrap()).await;
        let only_repo = RepoId::new(event.repo.parse().unwrap());
        crate::architecture_conformance_scheduler::flush_dirty(pool, deps, "test-node", Duration::ZERO, Some(only_repo)).await;
        outcome
    }

    /// `3-C4`: a push to a branch with an open MR publishes a real check
    /// run against that push's own sha (== the MR's own current head).
    #[tokio::test]
    async fn a_push_to_a_branch_with_an_open_mr_puts_the_finding_on_that_mrs_own_head_commit() {
        let (deps, merge_requests, repo_id, _repo_path, bare_path, work) = setup().await;
        // main must exist before a feature branch can meaningfully target it.
        commit_and_push(&work, &bare_path, "main", None, "initial").await;
        merge_requests.create(Uuid::new_v4(), repo_id, "main", repo_id, "feature", "Title", "Desc", "alice", false, None).await.unwrap();

        let sha = commit_and_push(&work, &bare_path, "feature", None, "work on feature").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/feature".to_string(), old: "0".repeat(40), new: sha.clone() };
        let pool = test_support::ephemeral_db_pool().await;
        let outcome = handle_and_flush(&pool, &deps, merge_requests.as_ref(), &event).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(check_run_exists(&pool, repo_id, &sha).await, "an open MR on the pushed branch must produce a real check run at that push's own sha");
    }

    /// A push to the default branch always runs, MR or not.
    #[tokio::test]
    async fn a_push_to_the_default_branch_runs_even_with_no_open_mr() {
        let (deps, merge_requests, repo_id, _repo_path, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", None, "straight to main").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha.clone() };
        let pool = test_support::ephemeral_db_pool().await;
        let outcome = handle_and_flush(&pool, &deps, merge_requests.as_ref(), &event).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(check_run_exists(&pool, repo_id, &sha).await, "the default branch must always be checked, regardless of any open MR");
    }

    /// A push to a non-default branch with no open MR at all has no
    /// audience yet -- see this module's own doc on why that's a
    /// deliberate no-op, not a bug.
    #[tokio::test]
    async fn a_push_to_a_branch_with_no_open_mr_and_not_the_default_branch_is_skipped() {
        let (deps, merge_requests, repo_id, _repo_path, bare_path, work) = setup().await;
        commit_and_push(&work, &bare_path, "main", None, "initial").await;
        let sha = commit_and_push(&work, &bare_path, "scratch", None, "nobody is reviewing this yet").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/scratch".to_string(), old: "0".repeat(40), new: sha.clone() };
        let pool = test_support::ephemeral_db_pool().await;
        let outcome = handle_and_flush(&pool, &deps, merge_requests.as_ref(), &event).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        assert!(!dirty_row_exists(&pool, repo_id, "scratch").await, "a branch with no open MR and no default-branch status must never even be marked dirty");
        assert!(!check_run_exists(&pool, repo_id, &sha).await, "a branch with no open MR and no default-branch status must not produce a check run");
    }

    /// A repo that never declared `architecture.yaml` at all (no
    /// `arch_source` row) is not "bound" -- must never produce a check
    /// run, even on its own default branch.
    #[tokio::test]
    async fn a_repo_with_no_architecture_model_at_all_is_never_checked() {
        let (deps, merge_requests, repo_id, ..) = setup().await;
        deps.architecture.clear(repo_id).await.unwrap(); // undo setup()'s own seeded arch_source row
        let pool = test_support::ephemeral_db_pool().await;
        let sha = "f".repeat(40);
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha.clone() };
        let outcome = handle_and_flush(&pool, &deps, merge_requests.as_ref(), &event).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");
        assert!(!check_run_exists(&pool, repo_id, &sha).await, "an unbound repo must never get a conformance check run");
    }
}
