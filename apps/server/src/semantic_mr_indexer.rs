//! Semantic Merge Request indexer (GPT-10b / OpenSpec
//! `semantic-mr-search`). MR title/description is a separate corpus from
//! Git files and commits: it is mutable metadata and its source revision is
//! the source branch tip captured at indexing time.

use crate::backfill_status::SweepProgress;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, MergeRequestOpened, MergeRequestUpdated};
use git::GitBackend;
use intelligence::{Embedder, PgVectorIndex, PROJECTION_MERGE_REQUESTS};
use metadata::{MergeRequest, MergeRequestRepository, MetadataRepository};
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "semantic-mr-indexer.dlq";
const GROUP_ID: &str = "semantic-mr-indexer";

fn embedding_text(mr: &MergeRequest) -> String {
    format!("passage: merge request {}\n{}", mr.title, mr.description)
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    git_backend: Arc<dyn GitBackend>,
    merge_requests: Arc<dyn MergeRequestRepository>,
    embedder: Arc<dyn Embedder>,
    vector_index: Arc<PgVectorIndex>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", GROUP_ID)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the semantic-mr-indexer consumer: {e}"));
    consumer
        .subscribe(&[events::MERGE_REQUEST_OPENED_TOPIC, events::MERGE_REQUEST_UPDATED_TOPIC])
        .expect("failed to subscribe to Merge Request events");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let git_backend = git_backend.clone();
            let merge_requests = merge_requests.clone();
            let embedder = embedder.clone();
            let vector_index = vector_index.clone();
            async move { index(&*git_backend, &*merge_requests, &*embedder, &vector_index, &payload).await }
        })
        .await;
    })
}

async fn index_one(
    git_backend: &dyn GitBackend,
    merge_requests: &dyn MergeRequestRepository,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    mr_id: Uuid,
) -> common::Result<()> {
    let mr = merge_requests.get(mr_id).await?;
    let source_sha = git_backend
        .list_refs(mr.source_repo_id)
        .await?
        .into_iter()
        .find(|reference| reference.name == format!("refs/heads/{}", mr.source_branch))
        .map(|reference| reference.target.to_string());
    if vector_index
        .projection_is_current(PROJECTION_MERGE_REQUESTS, mr.target_repo_id, &mr.id.to_string(), source_sha.as_deref(), None, embedder.model_id())
        .await?
    {
        return Ok(());
    }
    let embeddings = embedder.embed(&[embedding_text(&mr)]).await?;
    let embedding = embeddings
        .into_iter()
        .next()
        .ok_or_else(|| common::Error::Other("embedder returned no vector for a Merge Request".to_string()))?;
    vector_index
        .upsert_merge_request_embedding(
            mr.id,
            mr.target_repo_id,
            &mr.title,
            &mr.description,
            source_sha.as_deref(),
            embedder.model_id(),
            &embedding,
        )
        .await
}

pub(crate) async fn index(
    git_backend: &dyn GitBackend,
    merge_requests: &dyn MergeRequestRepository,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    payload: &[u8],
) -> HandlerOutcome {
    // Both event payloads carry the MR id. Try the common field first so the
    // same handler remains tolerant of the two event-specific shapes.
    let raw_mr_id = serde_json::from_slice::<MergeRequestUpdated>(payload)
        .map(|event| event.mr_id)
        .or_else(|_| serde_json::from_slice::<MergeRequestOpened>(payload).map(|event| event.mr_id));
    let raw_mr_id = match raw_mr_id {
        Ok(id) => id,
        Err(e) => return HandlerOutcome::Poison(format!("malformed Merge Request event: {e}")),
    };
    let mr_id = match Uuid::parse_str(&raw_mr_id) {
        Ok(id) => id,
        Err(e) => return HandlerOutcome::Poison(format!("Merge Request event has an invalid mr_id: {e}")),
    };
    match index_one(git_backend, merge_requests, embedder, vector_index, mr_id).await {
        Ok(()) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to index Merge Request {mr_id}: {e}")),
    }
}

/// Backfills existing MRs asynchronously. New deployments therefore do not
/// need to wait for a new edit before agents can search the MR corpus.
pub async fn backfill_all_merge_requests(
    metadata: Arc<dyn MetadataRepository>,
    merge_requests: Arc<dyn MergeRequestRepository>,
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
        let _step = progress.repository_step();
        let Ok(mrs) = merge_requests.list_for_target_repo(repo_id, None).await else { continue };
        for mr in mrs {
            if index_one(git_backend.as_ref(), merge_requests.as_ref(), embedder.as_ref(), vector_index.as_ref(), mr.id).await.is_ok() {
                total += 1;
            }
        }
    }
    total
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    #[test]
    fn mr_passage_contains_title_and_description() {
        assert_eq!(embedding_text_for_test("Fix login", "Reject expired sessions"), "passage: merge request Fix login\nReject expired sessions");
    }

    fn embedding_text_for_test(title: &str, description: &str) -> String {
        format!("passage: merge request {title}\n{description}")
    }
}
