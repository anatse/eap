//! `architecture.yaml` import on push (task 8a-5, `ARCHITECTURE.md`
//! §4.14, `tasks/architecture-model-plan.md` §2). Subscribes to
//! `RepositoryUpdated` — the same event `indexer::spawn_consumer`
//! already consumes for `commit_index`/`branch_metadata`/task-reference
//! extraction — and, for a push that lands on a repo's real default
//! branch, reads `architecture.yaml` at the new tip and replaces the
//! repo's projection (`architecture::ArchitectureStore`) with a fresh
//! parse. A separate consumer (own `group.id`, own DLQ topic), not a
//! second step riding `indexer`'s own pass: unlike commit-reference
//! extraction, this only ever cares about the file's content at the
//! pushed tip, never about walking the commits a push introduced, so
//! sharing `indexer`'s per-commit loop would buy nothing.
//!
//! **§9's "reimport by fact, not by monotonicity," applied literally.**
//! Every `RepositoryUpdated` for a bound repo's default branch compares
//! [`architecture::ArchitectureStore::current_source_sha`] against the
//! pushed `new` sha and reimports on *any* mismatch — this is what makes
//! a force-push-backwards (`1a-I5`) and a same-event replay (`1a-I4`)
//! both fall out of the same one code path with no special-casing:
//! there is no notion of "forward" or "backward" here at all, only
//! "does the stored fact match the current one."
//!
//! **A branch deletion is a deliberate no-op here**, unlike
//! `indexer::index`'s own handling of the same event shape. Clearing the
//! projection would need to know whether the deleted ref *was* the
//! default branch, and by the time this handler runs, `resolve_head`
//! can no longer answer that for a ref that no longer exists — and no
//! test in this phase's own suite (`1a-I1`..`1a-I7`) exercises "the
//! default branch itself gets deleted" (git hosting practice generally
//! disallows deleting the branch HEAD points to in the first place).
//! Handling it would be speculative; left as a real, named gap instead.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use architecture::ArchitectureStore;
use common::{Oid, RepoId};
use git::GitBackend;
use metadata::MetadataRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const ARCHITECTURE_IMPORT_DLQ_TOPIC: &str = "architecture-import.dlq";
const ARCHITECTURE_FILE_PATH: &str = "architecture.yaml";

#[derive(Clone)]
pub struct ArchitectureImportDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub metadata: Arc<dyn MetadataRepository>,
    pub store: ArchitectureStore,
}

pub fn spawn_consumer(brokers: &str, deps: ArchitectureImportDeps) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_group_id(brokers, "architecture-importer", deps)
}

/// Split out from [`spawn_consumer`] so a test can run several
/// independent consumer instances against the same broker without them
/// stealing each other's messages — the same reason `push_mirror_indexer`/
/// `search_indexer`'s own tests take an explicit `group.id`.
pub fn spawn_consumer_with_group_id(brokers: &str, group_id: &str, deps: ArchitectureImportDeps) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the architecture-import consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, ARCHITECTURE_IMPORT_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let deps = deps.clone();
            async move { import(&deps, &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

async fn import(deps: &ArchitectureImportDeps, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    if !event.r#ref.starts_with("refs/heads/") {
        return HandlerOutcome::Handled; // tags and everything else never touch the projection
    }
    if is_deletion(&event.new) {
        return HandlerOutcome::Handled; // see this module's own doc: a deliberate, named gap
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);

    let is_default = match is_default_branch(deps.git_backend.as_ref(), repo_id, &event.r#ref).await {
        Ok(v) => v,
        Err(e) => return HandlerOutcome::Retry(format!("resolve_head failed for repo {repo_id}: {e}")),
    };
    if !is_default {
        return HandlerOutcome::Handled; // 1a-I6: only the real default branch's push replaces the projection
    }

    // 1a-I4: a cheap, exact short-circuit before touching git or the
    // parser at all -- if the stored fact already matches the pushed
    // one, there is nothing to do.
    match deps.store.current_source_sha(repo_id).await {
        Ok(Some(current)) if current == event.new => return HandlerOutcome::Handled,
        Ok(_) => {}
        Err(e) => return HandlerOutcome::Retry(format!("failed to read the current architecture source_sha for repo {repo_id}: {e}")),
    }

    let org_id = match deps.metadata.get_repository(repo_id).await {
        Ok(repo) => repo.org_id,
        Err(e) => return HandlerOutcome::Retry(format!("failed to resolve the org for repo {repo_id}: {e}")),
    };

    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };

    let blob = match deps.git_backend.read_blob_at_path(repo_id, new_oid, ARCHITECTURE_FILE_PATH).await {
        Ok(blob) => blob,
        Err(e) => return HandlerOutcome::Retry(format!("failed to read {ARCHITECTURE_FILE_PATH} for repo {repo_id}: {e}")),
    };

    let Some(bytes) = blob else {
        // 1a-I3: no file at all -- no projection, no error. But §9's
        // "fact, not history" cuts both ways: if a projection already
        // exists (the file was deleted or renamed away on this very
        // push), leaving it would let a stale row survive forever with
        // nothing left to ever correct it.
        return match deps.store.clear(repo_id).await {
            Ok(()) => HandlerOutcome::Handled,
            Err(e) => HandlerOutcome::Retry(format!("failed to clear a removed architecture projection for repo {repo_id}: {e}")),
        };
    };

    let content = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => return record_error(deps, repo_id, org_id, &event.new, &format!("{ARCHITECTURE_FILE_PATH} is not valid UTF-8: {e}")).await,
    };

    match architecture::parse(&content) {
        Ok(model) => match deps.store.replace_model(repo_id, org_id, &event.new, &model).await {
            Ok(()) => HandlerOutcome::Handled,
            Err(e) => HandlerOutcome::Retry(format!("failed to store the architecture model for repo {repo_id}: {e}")),
        },
        // §8.15/1a-I2: a broken file on push is recorded, never rejected,
        // never treated as a reason to retry -- the parse itself will
        // never succeed on the next attempt any more than this one.
        Err(parse_err) => record_error(deps, repo_id, org_id, &event.new, &parse_err.to_string()).await,
    }
}

async fn record_error(deps: &ArchitectureImportDeps, repo_id: RepoId, org_id: Option<Uuid>, source_sha: &str, message: &str) -> HandlerOutcome {
    match deps.store.record_import_error(repo_id, org_id, source_sha, message).await {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to record an architecture import error for repo {repo_id}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::{LocalFilesystemRepositoryStorage, RepositoryStorage};

    const VALID_ONE_ELEMENT: &str = "elements:\n  - name: Alpha\n    kind: component\n";
    const VALID_TWO_ELEMENTS: &str = "elements:\n  - name: Alpha\n    kind: component\n  - name: Beta\n    kind: component\n";
    // `kind: not_a_real_kind` isn't a variant of `ElementKind` -- fails to
    // deserialize, a real `ParseError::Syntax`, not a hand-rolled fixture
    // pretending to be one.
    const BROKEN: &str = "elements:\n  - name: Alpha\n    kind: not_a_real_kind\n";

    async fn run_git(args: &[&str], cwd: &std::path::Path) {
        let status = tokio::process::Command::new("git").args(args).current_dir(cwd).status().await.unwrap();
        assert!(status.success(), "git {args:?} in {} failed", cwd.display());
    }

    async fn rev_parse(cwd: &std::path::Path, rev: &str) -> String {
        let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(cwd).output().await.unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A real bare repo (`GitBinaryBackend`) and a real Postgres pool --
    /// same shared-setup shape `indexer::tests::setup` already
    /// established for the sibling `RepositoryUpdated` consumer. Returns
    /// the deps plus the bare repo's path and a fresh work tree, so each
    /// test drives its own commits/pushes (the exact content and branch
    /// topology differ per test here, unlike `indexer`'s tests, which
    /// all share one fixed two-commit history).
    async fn setup() -> (ArchitectureImportDeps, RepoId, std::path::PathBuf, std::path::PathBuf) {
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
        let metadata_repo: Arc<dyn MetadataRepository> = Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let store = ArchitectureStore::new(pool);

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_path_buf();
        std::mem::forget(work);
        run_git(&["init", "--initial-branch=main"], &w).await;
        run_git(&["config", "user.email", "test@example.com"], &w).await;
        run_git(&["config", "user.name", "Test"], &w).await;

        let deps = ArchitectureImportDeps { git_backend, metadata: metadata_repo, store };
        (deps, repo_id, bare_path, w)
    }

    /// Writes `content` to `architecture.yaml` (or removes the file
    /// entirely when `content` is `None`), commits, and pushes `branch`
    /// to the bare repo -- returns the new commit sha.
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

    async fn arch_source_row(pool: &sqlx::PgPool, repo_id: RepoId) -> Option<(String, Option<String>, Option<String>)> {
        sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT source_sha, last_good_sha, parse_error FROM arch_source WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(pool)
        .await
        .unwrap()
    }

    async fn element_names(pool: &sqlx::PgPool, repo_id: RepoId) -> Vec<String> {
        let mut names: Vec<String> = sqlx::query_scalar("SELECT name FROM arch_element WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_all(pool)
            .await
            .unwrap();
        names.sort();
        names
    }

    #[tokio::test]
    async fn pushing_a_valid_architecture_yaml_builds_a_projection_with_the_pushed_source_sha() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, last_good_sha, parse_error) = arch_source_row(&pool, repo_id).await.expect("arch_source row should exist");
        assert_eq!(source_sha, sha);
        assert_eq!(last_good_sha, Some(sha));
        assert!(parse_error.is_none());
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()]);
    }

    #[tokio::test]
    async fn pushing_a_broken_architecture_yaml_keeps_the_previous_projection_and_records_the_parse_error() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let good_sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "good").await;
        let good_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: good_sha.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&good_event).unwrap()).await, HandlerOutcome::Handled));

        let broken_sha = commit_and_push(&work, &bare_path, "main", Some(BROKEN), "broken").await;
        let broken_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: good_sha.clone(), new: broken_sha.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&broken_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "a broken file on push must not be rejected, got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, last_good_sha, parse_error) = arch_source_row(&pool, repo_id).await.expect("arch_source row should exist");
        assert_eq!(source_sha, broken_sha, "the attempted sha is always recorded, good or bad");
        assert_eq!(last_good_sha, Some(good_sha), "the last *good* sha must not move on a failed import");
        assert!(parse_error.is_some(), "the parse failure must be recorded");
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "the previous valid projection must survive a broken push untouched");
    }

    #[tokio::test]
    async fn a_repository_with_no_architecture_yaml_produces_no_projection_and_no_error() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", None, "no architecture.yaml here").await;

        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        assert!(arch_source_row(&pool, repo_id).await.is_none(), "absence of the file must not create any row at all");
    }

    #[tokio::test]
    async fn re_pushing_the_same_commit_is_an_idempotent_no_op() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha };
        let payload = serde_json::to_vec(&event).unwrap();

        import(&deps, &payload).await;
        import(&deps, &payload).await;
        import(&deps, &payload).await;

        let pool = test_support::ephemeral_db_pool().await;
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "processing the identical event three times must not triplicate rows");
    }

    #[tokio::test]
    async fn force_pushing_the_branch_backwards_reimports_from_the_new_tip() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let c1 = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;
        let c1_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: c1.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&c1_event).unwrap()).await, HandlerOutcome::Handled));

        let c2 = commit_and_push(&work, &bare_path, "main", Some(VALID_TWO_ELEMENTS), "c2").await;
        let c2_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: c1.clone(), new: c2.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&c2_event).unwrap()).await, HandlerOutcome::Handled));

        let pool = test_support::ephemeral_db_pool().await;
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string(), "Beta".to_string()]);

        // Force the real branch back to c1, then deliver the event a real
        // pre-receive hook would produce for that push: old = c2, new = c1.
        run_git(&["push", "--force", bare_path.to_str().unwrap(), &format!("{c1}:refs/heads/main")], &work).await;
        let rollback_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: c2, new: c1.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&rollback_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let (source_sha, ..) = arch_source_row(&pool, repo_id).await.unwrap();
        assert_eq!(source_sha, c1, "the projection must reflect the new (rolled-back) tip, not stay stuck on the sha that used to be current");
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "reimport must reflect c1's own content, not a stale merge of both");
    }

    #[tokio::test]
    async fn a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let main_sha = commit_and_push(&work, &bare_path, "main", Some(VALID_ONE_ELEMENT), "c1").await;
        let main_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: main_sha.clone() };
        assert!(matches!(import(&deps, &serde_json::to_vec(&main_event).unwrap()).await, HandlerOutcome::Handled));

        let feature_sha = commit_and_push(&work, &bare_path, "feature", Some(VALID_TWO_ELEMENTS), "on a branch").await;
        let feature_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/feature".to_string(), old: "0".repeat(40), new: feature_sha };
        let outcome = import(&deps, &serde_json::to_vec(&feature_event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, ..) = arch_source_row(&pool, repo_id).await.unwrap();
        assert_eq!(source_sha, main_sha, "a push to a non-default branch must never move the projection's own source_sha");
        assert_eq!(element_names(&pool, repo_id).await, vec!["Alpha".to_string()], "the default branch's own projection must be untouched by a non-default push");
    }

    #[tokio::test]
    async fn a_first_ever_import_that_fails_to_parse_leaves_a_declared_but_unparsed_state_not_an_empty_model() {
        let (deps, repo_id, bare_path, work) = setup().await;
        let sha = commit_and_push(&work, &bare_path, "main", Some(BROKEN), "broken from the start").await;
        let event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: sha.clone() };
        let outcome = import(&deps, &serde_json::to_vec(&event).unwrap()).await;
        assert!(matches!(outcome, HandlerOutcome::Handled), "got {outcome:?}");

        let pool = test_support::ephemeral_db_pool().await;
        let (source_sha, last_good_sha, parse_error) =
            arch_source_row(&pool, repo_id).await.expect("a first-ever failed import must still leave a row -- 'declared but broken' is a real state, distinct from 'never declared'");
        assert_eq!(source_sha, sha);
        assert!(last_good_sha.is_none(), "there has never been a successful import for this repo");
        assert!(parse_error.is_some());
        assert!(element_names(&pool, repo_id).await.is_empty(), "a broken first import must leave no elements, not an empty model presented as though it were intentional");
    }
}
