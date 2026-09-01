//! Semantic indexer (Phase 7, 7C; `ARCHITECTURE.md` §4.13's Semantic
//! Index — "incremental indexing off the existing event bus"). Subscribes
//! to `RepositoryUpdated` directly and walks the same push's new commits
//! via `GitBackend::commit_log` — the identical shape `search_indexer.rs`
//! (P3-5) already established for the same event, embedding each
//! commit's message instead of adding it to a full-text index. See that
//! module's own doc for the reasoning shared here verbatim: an
//! independent walk (not chained off `commit_index`'s own writes),
//! per-node `group.id`, `auto.offset.reset = "latest"`.
//!
//! **Unlike `search_index`, `commit_embedding` is real Postgres, not
//! in-memory** — so, unlike `search_indexer`, this consumer's own
//! `group.id` is shared across nodes (`"semantic-indexer"`, no
//! `node_id` suffix), the same "one durable, shared read-model" shape
//! `indexer` (P2-6, `commit_index`) already uses. A `RepositoryUpdated`
//! only needs embedding once, ever, not once per node.
//!
//! **At-least-once, and idempotent, unlike `search_indexer`'s own named
//! gap.** `PgVectorIndex::upsert_commit_embedding` is `ON CONFLICT (repo_id,
//! sha) DO UPDATE` — a redelivered event re-embeds and overwrites the
//! same row rather than duplicating it, so this consumer doesn't carry
//! `search_indexer`'s own accepted "duplicate rows on redelivery" cost.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use common::RepoId;
use git::GitBackend;
use intelligence::{Embedder, VectorIndex};
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const SEMANTIC_INDEXER_DLQ_TOPIC: &str = "semantic-indexer.dlq";
const SEMANTIC_INDEXER_GROUP_ID: &str = "semantic-indexer";

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    git_backend: Arc<dyn GitBackend>,
    embedder: Arc<dyn Embedder>,
    vector_index: Arc<dyn VectorIndex>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", SEMANTIC_INDEXER_GROUP_ID)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the semantic-indexer consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, SEMANTIC_INDEXER_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let git_backend = git_backend.clone();
            let embedder = embedder.clone();
            let vector_index = vector_index.clone();
            async move { index(git_backend.as_ref(), embedder.as_ref(), vector_index.as_ref(), &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

async fn index(git_backend: &dyn GitBackend, embedder: &dyn Embedder, vector_index: &dyn VectorIndex, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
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
        Err(e) => return HandlerOutcome::Retry(format!("commit_log failed for repo {repo_id}: {e}")),
    };
    if commits.is_empty() {
        return HandlerOutcome::Handled;
    }

    let messages: Vec<String> = commits.iter().map(|c| c.message.clone()).collect();
    let embeddings = match embedder.embed(&messages).await {
        Ok(embeddings) => embeddings,
        Err(e) => return HandlerOutcome::Retry(format!("failed to embed {} commit message(s) for repo {repo_id}: {e}", commits.len())),
    };

    for (commit, embedding) in commits.iter().zip(embeddings.iter()) {
        if let Err(e) = vector_index.upsert_commit_embedding(repo_id, commit.oid.as_str(), embedder.model_id(), embedding).await {
            return HandlerOutcome::Retry(format!("failed to store the embedding for {repo_id}@{}: {e}", commit.oid));
        }
    }

    HandlerOutcome::Handled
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
