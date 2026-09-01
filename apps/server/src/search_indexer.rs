//! Search indexer (P3-5, `ARCHITECTURE.md` §3: "`Bus-->>Search:
//! RepositoryUpdated (reindex)`"). Subscribes to `RepositoryUpdated`
//! directly — the fifth real `dlq::run_with_dlq` adopter, after
//! `policy_relay`/`audit`/`webhooks`/`indexer` — and walks the same push's
//! new commits via `GitBackend::commit_log`, exactly the call
//! `apps/server::indexer` (P2-6) already makes for the identical event.
//!
//! **A second, independent walk of the same commits, not a read from
//! `commit_index`.** `ARCHITECTURE.md` §4.13/§4.8's own framing (§4.13:
//! "every capability here subscribes to the same `RepositoryUpdated` ...
//! events that already drive search and the commit indexer ... every one
//! is rebuildable by replay") describes search as an *independent*
//! `RepositoryUpdated` subscriber with its own read-model, not one
//! chained off `commit_index`'s writes — matching the Container diagram's
//! own arrow (`Bus-->>Search`, not `Indexer-->>Search`). This avoids
//! inventing a new synchronization/ordering dependency between two
//! independent consumer groups (search's own tantivy commit doesn't have
//! to wait for indexer's Postgres upsert to land first) at the cost of
//! one extra `commit_log` walk per push — the same tradeoff `mirror_scheduler`
//! already accepted for a comparable reason (its own independent
//! `outbox::record_push` call, not reusing another consumer's write path).
//!
//! **Per-node `group.id`, not shared — same reasoning as `policy_relay`.**
//! `main.rs`'s own `search_index` field is an in-memory index, one full,
//! independent copy per node (see that comment for why: `repo_root`, and
//! so any on-disk path under it, is routinely shared across nodes, but
//! tantivy's `IndexWriter` is not multi-writer-safe). A *shared* Kafka
//! `group.id` here would mean Kafka load-balances partitions across
//! nodes — each node's local index would hold only a subset of all
//! commits, and a query routed to a different node (this cluster's own
//! "no sticky routing" model) could silently miss real results. Each
//! node's `group.id` is therefore unique (`search-indexer-<node_id>`,
//! `policy_relay`'s own precedent for the identical reason).
//!
//! **`auto.offset.reset = "latest"`, not `"earliest"` — a real, deliberate
//! scope limit, found the hard way.** A first cut used `"earliest"`,
//! reasoning that a fresh per-node group id should replay the whole
//! `RepositoryUpdated` history so a newly-joined node's index starts
//! complete ("rebuildable by replay," `ARCHITECTURE.md` §4.13's own
//! words). In practice, on a long-lived broker that has accumulated a
//! large real backlog across many past sessions, a *fresh* consumer
//! group id — unique per node by design, see above — has no prior
//! committed offset and so replays that **entire** backlog from
//! scratch on every single boot, including every historical event whose
//! repository no longer exists on disk (each one a real `commit_log`
//! failure, retried with backoff before `run_with_dlq` moves on) —
//! confirmed by hand: a fresh boot took long enough to make even a
//! generous test deadline hang. `"latest"` avoids this outright: a node
//! starts empty and stays current from its own boot time forward, the
//! same tradeoff `policy_relay` already made for its own per-node
//! consumer (see that module's own doc) even though the underlying
//! reason differs (there: replay would be redundant, not wrong; here:
//! full replay is unboundedly expensive as history grows). **The real
//! consequence, named rather than hidden**: a node's search index has no
//! results for repository activity that predates that node's own boot —
//! a genuine gap, not a subtle one. Closing it for real needs a
//! deliberate backfill path (e.g. seeding from `commit_index`, P2-6's
//! own read-model, on cold start) — out of scope for this pass; see
//! `tasks/phase-3-context.md`'s P3-5 entry.
//!
//! **At-least-once, not exactly-once, and that's an accepted, bounded
//! cost, not a bug.** Unlike `commit_index`'s `ON CONFLICT DO NOTHING`
//! upsert, tantivy has no notion of "insert this document only if its sha
//! isn't already present" — a redelivered `RepositoryUpdated` (Kafka's
//! own at-least-once contract, `ARCHITECTURE.md` §4.2) re-adds the same
//! commit's document a second time, and a search for it would show a
//! duplicate row rather than silently deduping. Left unaddressed this
//! phase (a `sha`-keyed delete-then-add per document, or a periodic full
//! reindex from `commit_index`, would close this) because normal
//! operation redelivers rarely (only on a consumer crash/rebalance mid-batch,
//! per the DLQ module's own doc) and a search index's job is finding a
//! commit, not proving a de-duplicated count — named here as a real,
//! deliberately deferred scope limit rather than silently accepted.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryDeleted, RepositoryUpdated};
use common::RepoId;
use git::GitBackend;
use rdkafka::consumer::{Consumer, StreamConsumer};
use search::{CommitSearchIndex, IndexedCommit};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const SEARCH_INDEXER_DLQ_TOPIC: &str = "search-indexer.dlq";

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    node_id: &str,
    git_backend: Arc<dyn GitBackend>,
    search_index: Arc<CommitSearchIndex>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", format!("search-indexer-{node_id}"))
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the search-indexer consumer: {e}"));
    // NF-37: subscribed alongside `REPOSITORY_UPDATED_TOPIC` on the same
    // consumer/group id, not a second one -- one node-local index, one
    // writer, one real place to serialize every mutation against it
    // (`run_with_dlq`'s own single-message-at-a-time loop already gives
    // that for free across both topics).
    consumer
        .subscribe(&[events::REPOSITORY_UPDATED_TOPIC, events::REPOSITORY_DELETED_TOPIC])
        .expect("failed to subscribe to the repository-updated/repository-deleted topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, SEARCH_INDEXER_DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, _attempt| {
            let git_backend = git_backend.clone();
            let search_index = search_index.clone();
            async move {
                if topic == events::REPOSITORY_DELETED_TOPIC {
                    delete(search_index.as_ref(), &payload)
                } else {
                    index(git_backend.as_ref(), search_index.as_ref(), &payload).await
                }
            }
        })
        .await;
    })
}

/// The `RepositoryDeleted` handler -- deliberately synchronous (no
/// `.await` in its own body), unlike `index` above: `CommitSearchIndex::delete_repo`
/// is a plain, already-fast tantivy call, no `GitBackend` round trip
/// needed the way indexing a push's real commits requires.
// `pub(crate)`: `apps/server`'s own top-level test module calls this
// directly with a synthetic `RepositoryDeleted` payload, the same "skip
// the Kafka hop, call the handler directly" pattern `code_search_indexer::index`
// already established for NF-35's own real end-to-end test.
pub(crate) fn delete(search_index: &CommitSearchIndex, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryDeleted = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryDeleted payload: {e}")),
    };
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryDeleted.repo is not a UUID: {}", event.repo));
    };
    match search_index.delete_repo(RepoId::new(repo_uuid)) {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to delete repo {repo_uuid} from the search index: {e}")),
    }
}

/// Cold-start backfill: walks `commit_index` (P2-6's own persistent
/// read-model) in full and indexes every row into this node's fresh,
/// in-memory `search_index` before `spawn_consumer` starts consuming new
/// events — closes exactly the gap this module's own doc names ("a real
/// backfill path ... is what a future pass would add for cold-start
/// completeness"): without it, a freshly booted node has no results for
/// any activity that predates its own boot, a real gap found live
/// against the running demo server (a search for a common commit-message
/// word turned up only the handful of commits pushed since the last
/// restart). Keyset-paginated via `CommitIndexRepository::list_all_commits`'s
/// own `(repo_id, sha)` cursor, matching `commit_log_page`'s own "cost
/// the same against a huge history as a small one" shape — never
/// materializes the whole table in memory at once.
pub async fn backfill_from_commit_index(commit_index: &dyn metadata::CommitIndexRepository, search_index: &CommitSearchIndex) -> common::Result<usize> {
    const PAGE_SIZE: i64 = 1000;
    let mut cursor: Option<(RepoId, common::Oid)> = None;
    let mut total = 0usize;
    loop {
        let page = commit_index.list_all_commits(cursor.clone(), PAGE_SIZE).await?;
        if page.is_empty() {
            break;
        }
        let reached_last_page = page.len() < PAGE_SIZE as usize;
        cursor = page.last().map(|c| (c.repo_id, c.sha.clone()));

        let docs: Vec<IndexedCommit> = page
            .into_iter()
            .map(|c| IndexedCommit { repo_id: c.repo_id, sha: c.sha.to_string(), message: c.message, author_name: c.author_name, author_email: c.author_email, author_time: c.author_time })
            .collect();
        total += docs.len();
        search_index.index_commits(&docs)?;

        if reached_last_page {
            break;
        }
    }
    Ok(total)
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

async fn index(git_backend: &dyn GitBackend, search_index: &CommitSearchIndex, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    // A branch deletion has no new commits to index -- same "nothing to
    // walk" shortcut `apps/server::indexer` already takes.
    if is_deletion(&event.new) {
        return HandlerOutcome::Handled;
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);

    let Ok(new_oid) = common::Oid::new(event.new.clone()) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a real oid: {}", event.new));
    };
    let exclude = if is_deletion(&event.old) { None } else { common::Oid::new(event.old.clone()).ok() };

    let commits = match git_backend.commit_log(repo_id, exclude, new_oid).await {
        Ok(commits) => commits,
        Err(e) => {
            return HandlerOutcome::Retry(format!("commit_log failed for repo {repo_id}: {e}"));
        }
    };
    if commits.is_empty() {
        return HandlerOutcome::Handled;
    }

    let docs: Vec<IndexedCommit> = commits
        .into_iter()
        .map(|c| IndexedCommit {
            repo_id,
            sha: c.oid.to_string(),
            message: c.message,
            author_name: c.author.name,
            author_email: c.author.email,
            author_time: c.author_time,
        })
        .collect();

    match search_index.index_commits(&docs) {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to index {} commit(s) for repo {repo_id}: {e}", docs.len())),
    }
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
}
