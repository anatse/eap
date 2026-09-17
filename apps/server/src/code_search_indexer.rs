//! Code search indexer (NF-35, `new_features.md` §3.7 — "code search over
//! file content", `crates/search`'s own doc names this the deliberately
//! deferred future scope this task closes). Mirrors `search_indexer.rs`'s
//! own shape closely — same `RepositoryUpdated` subscription, same
//! per-node `group.id`/`"latest"`-offset reasoning (see that module's own
//! doc for the full "why," identical here), same at-least-once/no-dedupe
//! acceptance — but walks a push's own **diff**, not its commit list:
//! `new_features.md` §3.7's own DoD is "incremental indexing off each
//! push's own diff, not a full-tree walk." A commit-by-commit walk
//! (mirroring `search_indexer`'s own `commit_log` walk) would re-read and
//! re-index the same file's content once per commit that happens to touch
//! it within one push; diffing directly from the push's `old` tip to its
//! `new` tip yields the *net* file set that actually changed, read and
//! indexed exactly once regardless of how many commits it took to get
//! there.
//!
//! **Branch creation (`old` is the all-zero oid) diffs from
//! `git::EMPTY_TREE_OID` instead of skipping** — unlike commit-metadata
//! indexing, where a fresh branch's commits are already reachable and
//! `commit_log`'s own `exclude: None` walks them, a tree diff has no
//! equivalent "walk everything" mode of its own. Diffing from the real,
//! well-known empty-tree object (see that constant's own doc, and the
//! `crates/git` test proving it against a real repo's actual first
//! commit) reports every file in the new branch's tree as `Added` through
//! the exact same `diff_tree` call this module already makes for every
//! later push — the one real mechanism, not a second code path.
//!
//! **Exclusion policy** ([`excluded_from_code_search`]) — binaries (by
//! extension, `git::has_binary_extension`, the same table the blob-preview
//! fix made the single source of truth for "this isn't text"), vendored/
//! generated subtrees, and a size ceiling. A pure function, no I/O, unit-
//! tested directly (this module's own tests) rather than only provable
//! through an end-to-end fixture.
//!
//! **Cold-start backfill does not block server startup** — a named,
//! deliberate difference from `search_indexer::backfill_from_commit_index`
//! (that module's own doc: "out of scope for this pass" to fix), which
//! `main()` `.await`s before the server starts serving. Indexing every
//! repository's *current* file tree (via the same `EMPTY_TREE_OID` diff
//! trick, at each repo's own `resolve_head` tip) is a real, unbounded-by-
//! repo-count job — `main()` `tokio::spawn`s [`backfill_all_repositories`] instead of
//! awaiting it, so the server answers `/healthz` and every other route
//! immediately, with code search results simply incomplete (an ordinary,
//! self-healing "not yet backfilled" state, not an error) until the
//! background task catches up.

use crate::backfill_status::SweepProgress;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryDeleted, RepositoryUpdated};
use common::{Oid, RepoId};
use git::{ChangeKind, GitBackend};
use metadata::MetadataRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use search::{FileContentIndex, IndexedFile};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const CODE_SEARCH_INDEXER_DLQ_TOPIC: &str = "code-search-indexer.dlq";

/// A file this large is excluded outright, regardless of type — a named
/// judgment call (matches `git::has_binary_extension`'s own "the finite
/// set that actually matters" scoping discipline: a size ceiling is the
/// equivalent guard for search, not measured against a real corpus that
/// doesn't exist yet).
const MAX_INDEXABLE_FILE_SIZE: usize = 512 * 1024;

/// Path segments that mark a subtree as vendored/generated — never
/// hand-authored source worth full-text search, and often enormous on
/// their own (`node_modules` alone can dwarf the rest of a real repo).
const VENDORED_PATH_SEGMENTS: &[&str] = &["node_modules", "vendor", "target", "dist", "build", ".git"];

fn is_vendored_path(path: &str) -> bool {
    path.split('/').any(|segment| VENDORED_PATH_SEGMENTS.contains(&segment))
}

/// The real exclusion policy `new_features.md` §3.7's own DoD names:
/// binaries, vendored paths, a size ceiling. Pure, no I/O — the indexer
/// still separately drops content that fails UTF-8 decoding even after
/// passing this check (a real, if rare, residual case: an extension this
/// table doesn't recognize on a file that turns out to be binary anyway).
fn excluded_from_code_search(path: &str, size: usize) -> bool {
    git::has_binary_extension(path) || size > MAX_INDEXABLE_FILE_SIZE || is_vendored_path(path)
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    node_id: &str,
    git_backend: Arc<dyn GitBackend>,
    file_content_index: Arc<FileContentIndex>,
    batch_bytes: usize,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", format!("code-search-indexer-{node_id}"))
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the code-search-indexer consumer: {e}"));
    // NF-37: same reasoning as `search_indexer::spawn_consumer`'s
    // identical change -- one node-local index, one writer, subscribed on
    // the same consumer/group id rather than a second one.
    consumer
        .subscribe(&[events::REPOSITORY_UPDATED_TOPIC, events::REPOSITORY_DELETED_TOPIC])
        .expect("failed to subscribe to the repository-updated/repository-deleted topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, CODE_SEARCH_INDEXER_DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, _attempt| {
            let git_backend = git_backend.clone();
            let file_content_index = file_content_index.clone();
            async move {
                if topic == events::REPOSITORY_DELETED_TOPIC {
                    delete(file_content_index.as_ref(), &payload)
                } else {
                    index(git_backend.as_ref(), file_content_index.as_ref(), batch_bytes, &payload).await
                }
            }
        })
        .await;
    })
}

/// The `RepositoryDeleted` handler -- deliberately synchronous, same
/// reasoning as `search_indexer::delete`'s identical sibling.
// `pub(crate)`: same reasoning as `search_indexer::delete`'s identical
// visibility change.
pub(crate) fn delete(file_content_index: &FileContentIndex, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryDeleted = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryDeleted payload: {e}")),
    };
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryDeleted.repo is not a UUID: {}", event.repo));
    };
    match file_content_index.delete_repo(RepoId::new(repo_uuid)) {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to delete repo {repo_uuid} from the file-content search index: {e}")),
    }
}

/// Reads and filters one push's (or, from a cold-start backfill, one
/// repository's whole current tree's) net changed file set into indexable
/// documents, flushing to the real tantivy writer every time the running
/// batch's accumulated content crosses `batch_bytes` — never accumulating
/// an entire tree's content in memory at once. `at` is the tree to read
/// each surviving path's *current* content from — always the push's `new`
/// tip, so a file touched by several commits within the same push is read
/// exactly once, at its final state, never once per intermediate commit.
///
/// **The real, client-reported fix this exists for**
/// (`tasks/impr_and_errors.md`'s OOM blocker): the previous version of
/// this function collected every eligible file into one unbounded `Vec`
/// before a single `index_files` call for the whole diff — for a cold-
/// start backfill, "the whole diff" is a repository's *entire* current
/// tree. Measured directly (a synthetic 8,000-file/112 MB repository):
/// ~4.3x peak RSS over the raw content size, a one-time high-water-mark
/// spike that never shrinks back down, proportional to whichever single
/// repository being backfilled is largest. Batching by accumulated byte
/// size (not file count, which is unpredictable — a repo's files might be
/// 20 huge ones or thousands of tiny ones) bounds peak memory to roughly
/// one batch's worth regardless of repository size; `batch_bytes` itself
/// is `AppConfig::code_search_batch_bytes` (configurable per deployment's
/// own memory budget, not hardcoded).
///
/// Returns the total number of files actually indexed, or the first real
/// error `FileContentIndex::index_files` reports — a partial batch may
/// already have been written before an error on a later one; the same
/// at-least-once, no-dedupe acceptance this module's own doc already
/// names for the unbatched case, unchanged by batching.
async fn index_files_in_batches(git_backend: &dyn GitBackend, repo_id: RepoId, changes: Vec<git::PathChange>, at: Oid, file_content_index: &FileContentIndex, batch_bytes: usize) -> common::Result<usize> {
    let mut batch: Vec<IndexedFile> = Vec::new();
    let mut batch_size = 0usize;
    let mut total = 0usize;
    for change in changes {
        // Nothing to (re-)index for a deletion. The resulting stale
        // index entry for the file's old content is a real, named,
        // deferred gap -- `crates/search` has no delete-by-path method
        // any more than `CommitSearchIndex` has delete-by-repo (`NF-37`'s
        // own row names that exact absence), and closing it needs a
        // real design (delete-then-re-add per path, or a periodic full
        // reindex), not a rushed addition here.
        if matches!(change.kind, ChangeKind::Deleted) {
            continue;
        }
        let bytes = match git_backend.read_blob_at_path(repo_id, at.clone(), &change.path).await {
            Ok(Some(bytes)) => bytes,
            // Raced with a later push that already moved this path again
            // -- not worth failing the whole batch over one now-stale
            // entry, the same "ordinary race" acceptance
            // `repos.rs::list_repos` already documents for a comparable
            // race.
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(error = %e, repo_id = %repo_id, path = %change.path, "failed to read blob content for code search indexing, skipping this file");
                continue;
            }
        };
        if excluded_from_code_search(&change.path, bytes.len()) {
            continue;
        }
        let Ok(content) = String::from_utf8(bytes) else {
            // Passed the extension/size/vendored checks but isn't real
            // text after all -- an unrecognized binary extension. Skip
            // rather than index garbage into a text field.
            continue;
        };
        let blob_oid = change.new_oid.map(|oid| oid.to_string()).unwrap_or_default();
        batch_size += content.len();
        batch.push(IndexedFile { repo_id, path: change.path, blob_oid, content });
        if batch_size >= batch_bytes {
            total += batch.len();
            file_content_index.index_files(std::mem::take(&mut batch))?;
            batch_size = 0;
        }
    }
    if !batch.is_empty() {
        total += batch.len();
        file_content_index.index_files(batch)?;
    }
    Ok(total)
}

// `pub(crate)`, not private: `apps/server`'s own top-level test module
// calls this directly (mirroring `RepositoryUpdated`'s real production
// shape without the Kafka delivery hop) to get a real end-to-end proof of
// the diff-based incremental indexing this module's own doc promises --
// `search_indexer::index` stays private only because no analogous direct
// test exists for it yet, not because of a deliberate convention against
// this.
pub(crate) async fn index(git_backend: &dyn GitBackend, file_content_index: &FileContentIndex, batch_bytes: usize, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    if is_deletion(&event.new) {
        // A branch deletion has no new tree to diff against -- same
        // "nothing to walk" shortcut `search_indexer::index` already
        // takes for the identical case.
        return HandlerOutcome::Handled;
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);

    let Ok(new_oid) = Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };
    // A brand-new branch has no real prior tree to diff from -- the
    // well-known empty tree stands in (this module's own doc has the
    // full reasoning, proven against a real repo in `crates/git`).
    let old_oid = if is_deletion(&event.old) {
        match Oid::new(git::EMPTY_TREE_OID.to_string()) {
            Ok(oid) => oid,
            Err(e) => return HandlerOutcome::Poison(format!("EMPTY_TREE_OID is not a valid oid: {e}")),
        }
    } else {
        match Oid::new(event.old.clone()) {
            Ok(oid) => oid,
            Err(e) => return HandlerOutcome::Poison(format!("RepositoryUpdated.old is not a real oid: {e}")),
        }
    };

    // REQ-OPS-011: this handler re-reads each changed path's content itself
    // (inside index_files_in_batches, via read_blob_at_path) -- it never
    // needed diff_tree's line hunks, only the path/kind/oid composition
    // diff_tree_paths gives without reading any blob content to build them.
    let changes = match git_backend.diff_tree_paths(repo_id, old_oid, new_oid.clone()).await {
        Ok(changes) => changes,
        Err(e) => return HandlerOutcome::Retry(format!("diff_tree_paths failed for repo {repo_id}: {e}")),
    };
    if changes.is_empty() {
        return HandlerOutcome::Handled;
    }

    match index_files_in_batches(git_backend, repo_id, changes, new_oid, file_content_index, batch_bytes).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to index changed file(s) for repo {repo_id}: {e}")),
    }
}

/// Cold-start backfill: indexes every repository's *current* file tree
/// (its `resolve_head` branch tip, diffed from `git::EMPTY_TREE_OID` —
/// the same "every file in the tree reports as `Added`" trick
/// `index`/this module's own doc use for a brand-new branch, reused here
/// because a from-scratch backfill needs the identical "everything in
/// this tree" result). **Meant to be `tokio::spawn`ed by the caller, not
/// awaited** — this module's own doc names why: unlike
/// `search_indexer::backfill_from_commit_index`, this must not block
/// server startup. A repository with no commits yet (`resolve_head`
/// returns `None`) or with a HEAD branch missing from `list_refs` (a
/// real, if rare, race against a concurrent branch delete) is skipped,
/// not treated as an error — the same "ordinary, not exceptional" stance
/// `browse::resolve_ref` already takes for an unborn HEAD.
///
/// **Coverage is checked per repository, not once for the whole index**
/// (`openspec/changes/backfill-resource-budget-at-scale` task 5.3, fixed
/// 2026-09-09). A prior version of this function bailed out entirely —
/// `if !file_content_index.is_empty() { return; }` — the moment *any*
/// repository had ever been backfilled, on the reasoning that this index
/// intentionally stores historical blob revisions and re-running the same
/// tree through it would duplicate documents rather than upsert
/// ([`FileContentIndex::is_empty`]'s own doc). That reasoning is correct
/// for a repository already covered, but the whole-index check applied it
/// to every repository at once: a repository created (or git-imported
/// with pre-existing history) *after* the first backfill had already run
/// would never be indexed by any later restart either — only by its own
/// future live `RepositoryUpdated` pushes, which a repository imported
/// with history and no further pushes may never produce. Checking
/// [`FileContentIndex::has_repo`] per repository fixes exactly this case
/// while keeping the original no-duplication guarantee for every
/// repository that already has content.
pub async fn backfill_all_repositories(metadata: Arc<dyn MetadataRepository>, git_backend: Arc<dyn GitBackend>, file_content_index: Arc<FileContentIndex>, batch_bytes: usize, progress: Arc<SweepProgress>) -> usize {
    let repo_ids = match metadata.list_all_repository_ids().await {
        Ok(ids) => ids,
        Err(e) => {
            progress.set_repositories_total(0);
            tracing::error!(error = %e, "code-search backfill: failed to list repositories, skipping backfill entirely");
            return 0;
        }
    };
    progress.set_repositories_total(repo_ids.len());

    let mut total = 0usize;
    for repo_id in repo_ids {
        let _step = progress.repository_step();
        match file_content_index.has_repo(repo_id) {
            Ok(true) => continue, // already covered by an earlier backfill or live pushes -- do not re-append its content
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %e, repo_id = %repo_id, "code-search backfill: failed to check existing coverage, skipping this repository");
                continue;
            }
        }
        let branch = match git_backend.resolve_head(repo_id).await {
            Ok(Some(branch)) => branch,
            Ok(None) => continue, // no commits yet -- nothing to index
            Err(e) => {
                tracing::warn!(error = %e, repo_id = %repo_id, "code-search backfill: resolve_head failed, skipping this repository");
                continue;
            }
        };
        let refs = match git_backend.list_refs(repo_id).await {
            Ok(refs) => refs,
            Err(e) => {
                tracing::warn!(error = %e, repo_id = %repo_id, "code-search backfill: list_refs failed, skipping this repository");
                continue;
            }
        };
        let Some(tip) = refs.iter().find(|r| r.name == format!("refs/heads/{branch}")).map(|r| r.target.clone()) else {
            continue; // raced with a concurrent branch delete -- ordinary, not an error
        };
        let empty_tree = Oid::new(git::EMPTY_TREE_OID.to_string()).expect("EMPTY_TREE_OID is a hardcoded, always-valid constant");
        let diff = match git_backend.diff_tree(repo_id, empty_tree, tip.clone(), git::DiffBudget::unlimited()).await {
            Ok(diff) => diff,
            Err(e) => {
                tracing::warn!(error = %e, repo_id = %repo_id, "code-search backfill: diff_tree failed, skipping this repository");
                continue;
            }
        };
        // `index_files_in_batches` only ever wants paths (task 2.2); this
        // call site's own `diff_tree(EMPTY_TREE_OID, tip)` is task 2.5's
        // own named target to replace with a direct tree walk, not touched
        // here -- converting its already-built `.files` costs nothing
        // itself, since no blob content was read to produce them.
        let changes: Vec<git::PathChange> = diff.files.into_iter().map(|f| git::PathChange { path: f.path, kind: f.kind, old_oid: f.old_oid, new_oid: f.new_oid }).collect();
        match index_files_in_batches(git_backend.as_ref(), repo_id, changes, tip, file_content_index.as_ref(), batch_bytes).await {
            Ok(indexed) => total += indexed,
            Err(e) => tracing::warn!(error = %e, repo_id = %repo_id, "code-search backfill: failed to index this repository's files"),
        }
    }
    total
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn is_deletion_recognizes_the_all_zero_oid_and_nothing_else() {
        assert!(is_deletion(&"0".repeat(40)));
        assert!(!is_deletion("1234567890123456789012345678901234567890"));
    }

    #[test]
    fn excludes_a_known_binary_extension_regardless_of_size() {
        assert!(excluded_from_code_search("logo.png", 10), "a tiny PNG must still be excluded by extension");
        assert!(excluded_from_code_search("notes.pdf", 10), "a tiny PDF must still be excluded by extension");
    }

    #[test]
    fn excludes_anything_over_the_size_ceiling_regardless_of_extension() {
        assert!(excluded_from_code_search("huge.rs", MAX_INDEXABLE_FILE_SIZE + 1), "a real source file over the size ceiling must still be excluded");
        assert!(!excluded_from_code_search("small.rs", MAX_INDEXABLE_FILE_SIZE), "exactly at the ceiling must not be excluded");
    }

    #[test]
    fn excludes_a_vendored_subtree_at_any_depth() {
        assert!(excluded_from_code_search("node_modules/left-pad/index.js", 10));
        assert!(excluded_from_code_search("web/node_modules/react/index.js", 10), "a vendored segment nested deep in the path must still be caught");
        assert!(excluded_from_code_search("vendor/github.com/pkg/errors/errors.go", 10));
        assert!(excluded_from_code_search("target/debug/build/foo.rs", 10));
    }

    #[test]
    fn does_not_exclude_a_real_small_source_file_outside_any_vendored_path() {
        assert!(!excluded_from_code_search("src/main.rs", 1024));
        assert!(!excluded_from_code_search("apps/server/src/main.rs", 1024), "a path segment that merely contains a vendored word as a substring (none here) must not false-positive");
    }

    #[test]
    fn a_path_segment_must_match_exactly_not_as_a_substring() {
        // "vendor" must match the whole segment, not any path that merely
        // contains it as a substring (e.g. a real directory named
        // "vendorized-assets" is not the vendored-dependency convention
        // this policy exists for).
        assert!(!excluded_from_code_search("vendorized-assets/notes.txt", 10));
    }
}
