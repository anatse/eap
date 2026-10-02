//! Semantic file-content indexer (GPT-10a / OpenSpec `semantic-file-search`).
//!
//! This is the vector counterpart of `code_search_indexer`: it consumes the
//! same repository update event and indexes the net text-file state at the
//! current default-branch tip. Non-default ref updates are acknowledged
//! without embedding because the public semantic-file contract is over a
//! repository's current files, not every temporary feature branch. The vector
//! row records the blob oid, so an agent can retrieve exactly the content it
//! searched rather than confusing a current file with an older embedding.
//! Binary, generated, vendored and oversized files are excluded with the same
//! safety boundary as full-text code search.

use crate::backfill_status::SweepProgress;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryDeleted, RepositoryUpdated};
use common::{Oid, RepoId};
use git::{ChangeKind, GitBackend};
use intelligence::code_chunks::{chunk_file, is_code_path, passage_text, preview};
use intelligence::{CodeChunkRow, Embedder, PgVectorIndex};
use metadata::MetadataRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "semantic-file-indexer.dlq";
const GROUP_ID: &str = "semantic-file-indexer";
// A single repository update can require a full-tree walk and many ONNX
// embedding batches. The default Kafka poll interval is five minutes, which
// is shorter than that legitimate handler can take and causes the consumer
// to lose its membership before it can commit the offset.
const MAX_POLL_INTERVAL_MS: &str = "1800000";
const MAX_FILE_BYTES: usize = 512 * 1024;
/// A source file is cut into windows, so it may be far longer than the whole-file limit above.
const MAX_CODE_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Windows embedded per call of the model.
const CODE_CHUNK_EMBED_BATCH: usize = 32;
const MAX_BATCH_BYTES: usize = 256 * 1024;
const VENDORED_SEGMENTS: &[&str] = &["node_modules", "vendor", "target", "dist", "build", ".git"];

/// The half of [`excluded`] that needs only the path. Split out so the
/// cold-start backfill can rule a path out, and consult its coverage, before
/// paying to read the blob — the size half is the only part that needs the
/// content in hand.
fn excluded_by_path(path: &str) -> bool {
    git::has_binary_extension(path) || path.split('/').any(|part| VENDORED_SEGMENTS.contains(&part))
}

fn excluded(path: &str, size: usize) -> bool {
    size > MAX_FILE_BYTES || excluded_by_path(path)
}

/// Whether a file's windows are indexed: source code, not vendored or generated, small enough to read.
fn code_chunks_wanted(path: &str, size: usize) -> bool {
    is_code_path(path) && !excluded_by_path(path) && size <= MAX_CODE_FILE_BYTES
}

/// Cuts a source file into windows, embeds them and replaces the file's stored windows with them. The file's
/// windows are replaced as a whole, so none of an older version is left behind.
async fn index_code_chunks(embedder: &dyn Embedder, vector_index: &PgVectorIndex, repo_id: RepoId, source_sha: &str, path: &str, blob_oid: &str, content: &str) -> common::Result<usize> {
    let chunks = chunk_file(path, content);
    let mut rows: Vec<CodeChunkRow> = Vec::with_capacity(chunks.len());
    for batch in chunks.chunks(CODE_CHUNK_EMBED_BATCH) {
        let texts: Vec<String> = batch.iter().map(|chunk| passage_text(path, chunk)).collect();
        let vectors = embedder.embed(&texts).await?;
        if vectors.len() != batch.len() {
            return Err(common::Error::Other(format!("embedder returned {} vectors for {} code windows", vectors.len(), batch.len())));
        }
        for (chunk, embedding) in batch.iter().zip(vectors) {
            rows.push(CodeChunkRow { start_line: i32::try_from(chunk.start_line).unwrap_or(i32::MAX), end_line: i32::try_from(chunk.end_line).unwrap_or(i32::MAX), preview: preview(chunk), is_test: chunk.in_tests, embedding });
        }
    }
    vector_index.replace_code_chunks(repo_id, path, source_sha, blob_oid, embedder.model_id(), &rows).await?;
    Ok(rows.len())
}

fn embedding_text(path: &str, content: &str) -> String {
    // E5 models distinguish query/passages by prefix. Keeping the path in
    // the passage improves retrieval for agents asking about a named file.
    format!("passage: file {path}\n{content}")
}

fn is_default_branch_ref(ref_name: &str, default_branch: &str) -> bool {
    ref_name == format!("refs/heads/{default_branch}")
}

fn is_missing_repository_error(error: &str) -> bool {
    error.contains("does not appear to be a git repository")
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    git_backend: Arc<dyn GitBackend>,
    embedder: Arc<dyn Embedder>,
    vector_index: Arc<PgVectorIndex>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = consumer_config(brokers)
        .create()
        .unwrap_or_else(|e| panic!("failed to create the semantic-file-indexer consumer: {e}"));
    consumer
        .subscribe(&[events::REPOSITORY_UPDATED_TOPIC, events::REPOSITORY_DELETED_TOPIC])
        .expect("failed to subscribe to repository update/deletion topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, _attempt| {
            let git_backend = git_backend.clone();
            let embedder = embedder.clone();
            let vector_index = vector_index.clone();
            async move {
                if topic == events::REPOSITORY_DELETED_TOPIC {
                    delete(vector_index.as_ref(), &payload).await
                } else {
                    index(git_backend.as_ref(), embedder.as_ref(), vector_index.as_ref(), &payload).await
                }
            }
        })
        .await;
    })
}

fn consumer_config(brokers: &str) -> rdkafka::ClientConfig {
    let mut config = rdkafka::ClientConfig::new();
    config
        .set("bootstrap.servers", brokers)
        .set("group.id", GROUP_ID)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .set("max.poll.interval.ms", MAX_POLL_INTERVAL_MS);
    config
}

fn parse_repo(value: &str) -> std::result::Result<RepoId, HandlerOutcome> {
    Uuid::parse_str(value)
        .map(RepoId::new)
        .map_err(|e| HandlerOutcome::Poison(format!("repository id is not a UUID: {e}")))
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

async fn delete(vector_index: &PgVectorIndex, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryDeleted = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryDeleted payload: {e}")),
    };
    let repo_id = match parse_repo(&event.repo) {
        Ok(id) => id,
        Err(outcome) => return outcome,
    };
    if let Err(e) = vector_index.delete_code_chunks_for_repo(repo_id).await {
        return HandlerOutcome::Retry(format!("failed to delete code chunks for {repo_id}: {e}"));
    }
    match vector_index.delete_file_embeddings_for_repo(repo_id).await {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to delete semantic file embeddings for {repo_id}: {e}")),
    }
}

async fn flush(
    repo_id: RepoId,
    source_sha: &str,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    batch: &mut Vec<(String, String, String)>,
) -> common::Result<usize> {
    if batch.is_empty() {
        return Ok(0);
    }
    let texts: Vec<String> = batch.iter().map(|(path, _, content)| embedding_text(path, content)).collect();
    let embeddings = embedder.embed(&texts).await?;
    if embeddings.len() != batch.len() {
        return Err(common::Error::Other(format!("embedder returned {} vectors for {} files", embeddings.len(), batch.len())));
    }
    for ((path, blob_oid, _), embedding) in batch.iter().zip(embeddings.iter()) {
        vector_index.upsert_file_embedding(repo_id, path, source_sha, blob_oid, embedder.model_id(), embedding).await?;
    }
    let count = batch.len();
    batch.clear();
    Ok(count)
}

pub(crate) async fn index(
    git_backend: &dyn GitBackend,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    payload: &[u8],
) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    if is_deletion(&event.new) {
        return HandlerOutcome::Handled;
    }
    let repo_id = match parse_repo(&event.repo) {
        Ok(id) => id,
        Err(outcome) => return outcome,
    };
    let default_branch = match git_backend.resolve_head(repo_id).await {
        Ok(Some(branch)) => branch,
        // A repository without a default branch has no current file corpus
        // to index. A transient Git error must remain retryable instead.
        Ok(None) => return HandlerOutcome::Handled,
        Err(error) => {
            let message = error.to_string();
            if is_missing_repository_error(&message) {
                // The event log can outlive a repository's local Git storage
                // (for example after repository deletion). Retrying such an
                // event only burns five attempts before dead-lettering a
                // permanently unprocessable update.
                tracing::warn!(%repo_id, error = %message, "skipping semantic update for missing repository storage");
                return HandlerOutcome::Handled;
            }
            return HandlerOutcome::Retry(format!("failed to resolve default branch for {repo_id}: {message}"));
        }
    };
    if !is_default_branch_ref(&event.r#ref, &default_branch) {
        return HandlerOutcome::Handled;
    }
    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };
    if is_deletion(&event.old) {
        return match backfill_repository(git_backend, embedder, vector_index, repo_id, new_oid).await {
            Ok(_) => HandlerOutcome::Handled,
            Err(error) => HandlerOutcome::Retry(format!("failed to index default branch tree: {error}")),
        };
    }
    let old_oid = match Oid::new(event.old.clone()) {
        Ok(oid) => oid,
        Err(e) => return HandlerOutcome::Poison(format!("RepositoryUpdated.old is not a real oid: {e}")),
    };
    // REQ-OPS-011: this handler re-reads each changed path's content itself
    // (below, via read_blob_at_path) -- it never needed diff_tree's line
    // hunks, only the path/kind/oid composition diff_tree_paths gives
    // without reading any blob content to build them.
    let changes = match git_backend.diff_tree_paths(repo_id, old_oid, new_oid.clone()).await {
        Ok(changes) => changes,
        Err(e) => return HandlerOutcome::Retry(format!("diff_tree_paths failed for {repo_id}: {e}")),
    };
    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    for change in changes {
        if let ChangeKind::Renamed { from, .. } = &change.kind {
            if let Err(e) = vector_index.delete_file_embedding(repo_id, from).await {
                return HandlerOutcome::Retry(format!("failed to remove renamed file embedding: {e}"));
            }
            if is_code_path(from)
                && let Err(e) = vector_index.delete_code_chunks(repo_id, from).await
            {
                return HandlerOutcome::Retry(format!("failed to remove the code chunks of a renamed file: {e}"));
            }
        }
        if matches!(change.kind, ChangeKind::Deleted) {
            if let Err(e) = vector_index.delete_file_embedding(repo_id, &change.path).await {
                return HandlerOutcome::Retry(format!("failed to remove deleted file embedding: {e}"));
            }
            if is_code_path(&change.path)
                && let Err(e) = vector_index.delete_code_chunks(repo_id, &change.path).await
            {
                return HandlerOutcome::Retry(format!("failed to remove the code chunks of a deleted file: {e}"));
            }
            continue;
        }
        let bytes = match git_backend.read_blob_at_path(repo_id, new_oid.clone(), &change.path).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(e) => return HandlerOutcome::Retry(format!("failed to read {}: {e}", change.path)),
        };
        // The windows of a source file first: such a file may be too large for the whole-file index and still be indexed here.
        if is_code_path(&change.path) {
            let blob = change.new_oid.as_ref().map(|oid| oid.to_string()).unwrap_or_default();
            let outcome = match std::str::from_utf8(&bytes) {
                Ok(text) if code_chunks_wanted(&change.path, bytes.len()) => index_code_chunks(embedder, vector_index, repo_id, &event.new, &change.path, &blob, text).await.map(|_| ()),
                // No longer indexable (too large, vendored, not text): its old windows go.
                _ => vector_index.delete_code_chunks(repo_id, &change.path).await,
            };
            if let Err(e) = outcome {
                return HandlerOutcome::Retry(format!("failed to index the code of {}: {e}", change.path));
            }
        }
        if excluded(&change.path, bytes.len()) {
            if let Err(e) = vector_index.delete_file_embedding(repo_id, &change.path).await {
                return HandlerOutcome::Retry(format!("failed to remove excluded file embedding: {e}"));
            }
            continue;
        }
        let Ok(content) = String::from_utf8(bytes) else {
            if let Err(e) = vector_index.delete_file_embedding(repo_id, &change.path).await {
                return HandlerOutcome::Retry(format!("failed to remove binary file embedding: {e}"));
            }
            continue;
        };
        batch_bytes += content.len();
        batch.push((change.path, change.new_oid.map(|oid| oid.to_string()).unwrap_or_default(), content));
        if batch_bytes >= MAX_BATCH_BYTES {
            if let Err(e) = flush(repo_id, &event.new, embedder, vector_index, &mut batch).await {
                return HandlerOutcome::Retry(format!("failed to index semantic files: {e}"));
            }
            batch_bytes = 0;
        }
    }
    match flush(repo_id, &event.new, embedder, vector_index, &mut batch).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to index semantic files: {e}")),
    }
}

/// Replays each repository's current default branch through the same event
/// handler used for pushes. It is deliberately spawned by `main`; semantic
/// search may be incomplete during recovery, but startup stays available.
pub async fn backfill_all_repositories(
    metadata: Arc<dyn MetadataRepository>,
    git_backend: Arc<dyn GitBackend>,
    embedder: Arc<dyn Embedder>,
    vector_index: Arc<PgVectorIndex>,
    progress: Arc<SweepProgress>,
) -> usize {
    let Ok(repo_ids) = metadata.list_all_repository_ids().await else {
        progress.set_repositories_total(0);
        return 0;
    };
    progress.set_repositories_total(repo_ids.len());
    let mut total = 0;
    for repo_id in repo_ids {
        // Task 2.2: counts this repository as visited on every exit from
        // the loop body, including the `continue`s below -- see
        // `SweepProgress::repository_step`.
        let _step = progress.repository_step();
        let Ok(Some(branch)) = git_backend.resolve_head(repo_id).await else { continue };
        let Ok(refs) = git_backend.list_refs(repo_id).await else { continue };
        let Some(tip) = refs.iter().find(|r| r.name == format!("refs/heads/{branch}")).map(|r| r.target.to_string()) else { continue };
        let Ok(tip) = Oid::new(tip) else { continue };

        // A full-tree backfill must not use `diff_tree(EMPTY_TREE_OID, tip)`:
        // that API intentionally computes line hunks for the diff UI, which
        // turns a large repository into a very large temporary allocation.
        // Walk the tree directly and keep the same byte-bounded embedding
        // batches as the push path instead.
        match backfill_repository(git_backend.as_ref(), embedder.as_ref(), vector_index.as_ref(), repo_id, tip).await {
            Ok(indexed) => total += indexed,
            Err(error) => tracing::warn!(%repo_id, %error, "semantic file backfill failed for repository"),
        }
    }
    total
}

/// Indexes the files present at one repository tip without constructing a
/// `TreeDiff`.  `diff_tree` is the right primitive for an incremental push,
/// where its hunks are useful, but a cold-start scan only needs paths, blob
/// ids and content.  Keeping the traversal iterative also avoids building a
/// recursive future for deeply nested repositories.
///
/// The per-entry order below is deliberate and is what makes a restart over
/// an already-indexed instance cheap: rule the path out, then check coverage,
/// and only then read the blob. Reading first (as this loop originally did)
/// means a fully-covered repository still pays a Git object read for every
/// file in its tree on every restart, purely to hand the bytes to a coverage
/// check that was going to skip them. The whole tree's coverage is fetched in
/// one query up front for the same reason — see
/// `PgVectorIndex::file_coverage_snapshot`, which also documents why the
/// blob oid rather than the branch tip is the freshness key here.
pub(crate) async fn backfill_repository(
    git_backend: &dyn GitBackend,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    repo_id: RepoId,
    tip: Oid,
) -> common::Result<usize> {
    let covered = vector_index.file_coverage_snapshot(repo_id, embedder.model_id()).await?;
    let chunk_covered = vector_index.code_chunk_coverage_snapshot(repo_id, embedder.model_id()).await?;
    let mut directories = vec![String::new()];
    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    let mut total = 0usize;

    while let Some(directory) = directories.pop() {
        let Some(entries) = git_backend.list_tree(repo_id, tip.clone(), &directory).await? else { continue };
        for entry in entries {
            let path = if directory.is_empty() { entry.name.clone() } else { format!("{directory}/{}", entry.name) };
            if entry.is_dir {
                directories.push(path);
                continue;
            }
            if entry.is_submodule {
                continue;
            }
            if excluded_by_path(&path) {
                continue;
            }
            let blob_oid = entry.oid.to_string();
            let file_current = covered.get(&path).is_some_and(|indexed| *indexed == blob_oid);
            let chunks_current = !is_code_path(&path) || chunk_covered.get(&path).is_some_and(|indexed| *indexed == blob_oid);
            if file_current && chunks_current {
                continue;
            }
            let Some(bytes) = git_backend.read_blob_at_path(repo_id, tip.clone(), &path).await? else { continue };
            // The windows of a source file, even one too large for the whole-file index.
            if !chunks_current && code_chunks_wanted(&path, bytes.len()) {
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    total += index_code_chunks(embedder, vector_index, repo_id, tip.as_str(), &path, &blob_oid, text).await?;
                }
            }
            if file_current || bytes.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(content) = String::from_utf8(bytes) else { continue };
            batch_bytes += content.len();
            batch.push((path, blob_oid, content));
            if batch_bytes >= MAX_BATCH_BYTES {
                total += flush(repo_id, tip.as_str(), embedder, vector_index, &mut batch).await?;
                batch_bytes = 0;
            }
        }
    }

    total += flush(repo_id, tip.as_str(), embedder, vector_index, &mut batch).await?;
    Ok(total)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn only_the_current_default_branch_is_embedded() {
        assert!(is_default_branch_ref("refs/heads/master", "master"));
        assert!(!is_default_branch_ref("refs/heads/feature/large-rewrite", "master"));
        assert!(!is_default_branch_ref("refs/tags/v1.0.0", "master"));
    }

    #[test]
    fn missing_repository_storage_is_terminal_for_a_live_update() {
        assert!(is_missing_repository_error("gix failed to open repo: does not appear to be a git repository"));
        assert!(!is_missing_repository_error("permission denied while opening repository"));
    }

    #[test]
    fn consumer_allows_long_running_embedding_handlers_to_commit() {
        let config = consumer_config("127.0.0.1:9092");

        assert_eq!(config.get("max.poll.interval.ms"), Some(MAX_POLL_INTERVAL_MS));
    }

    #[test]
    fn excludes_binary_generated_vendored_and_oversized_files() {
        assert!(excluded("target/debug/app", 1));
        assert!(excluded("src/logo.png", 1));
        assert!(excluded("vendor/lib.rs", 1));
        assert!(excluded("src/lib.rs", MAX_FILE_BYTES + 1));
        assert!(!excluded("src/lib.rs", 100));
    }

    /// The backfill loop rules a path out before it has the blob in hand, so
    /// the path-only half must decide exactly the same paths the combined
    /// check does — anything it misses would be read from Git on every
    /// restart of an already-indexed instance, which is the cost this split
    /// exists to remove.
    #[test]
    fn path_only_exclusion_agrees_with_the_full_check_on_everything_but_size() {
        for path in ["target/debug/app", "src/logo.png", "vendor/lib.rs", "node_modules/x.js", "src/lib.rs", "README.md"] {
            assert_eq!(excluded_by_path(path), excluded(path, 1), "path-only and full exclusion disagree on {path}");
        }
        // Size is the one thing the path-only half cannot know, and the
        // backfill loop re-checks it after reading the blob.
        assert!(!excluded_by_path("src/lib.rs"));
        assert!(excluded("src/lib.rs", MAX_FILE_BYTES + 1));
    }

    #[test]
    fn passage_contains_path_and_e5_prefix() {
        assert_eq!(embedding_text("src/auth.rs", "fn login() {}"), "passage: file src/auth.rs\nfn login() {}");
    }
}
