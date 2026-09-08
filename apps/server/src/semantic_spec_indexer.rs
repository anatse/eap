//! Semantic OpenSpec requirement indexer (GPT-10c / OpenSpec
//! `semantic-specification-search`). Requirements are projected by the
//! asynchronous spec importer first; this consumer waits for that projection
//! to reach the pushed SHA before embedding it, so it never indexes a stale
//! requirement set under a new commit identity.

use crate::backfill_status::SweepProgress;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use common::RepoId;
use git::GitBackend;
use intelligence::{Embedder, PgVectorIndex, PROJECTION_SPEC_REQUIREMENTS};
use metadata::MetadataRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "semantic-spec-indexer.dlq";
const GROUP_ID: &str = "semantic-spec-indexer";
const EMBEDDING_BATCH_SIZE: usize = 32;

type RequirementRow = (Uuid, String, String, String, String, String);

fn embedding_text(capability_key: &str, requirement_key: &str, name: &str, text: &str) -> String {
    format!("passage: OpenSpec requirement {capability_key} {requirement_key} {name}\n{text}")
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    db_pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    embedder: Arc<dyn Embedder>,
    vector_index: Arc<PgVectorIndex>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", GROUP_ID)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the semantic-spec-indexer consumer: {e}"));
    consumer
        .subscribe(&[events::REPOSITORY_UPDATED_TOPIC])
        .expect("failed to subscribe to repository updates for the semantic spec indexer");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let db_pool = db_pool.clone();
            let git_backend = git_backend.clone();
            let embedder = embedder.clone();
            let vector_index = vector_index.clone();
            async move { index(&db_pool, git_backend.as_ref(), &*embedder, &vector_index, &payload).await }
        })
        .await;
    })
}

async fn index_repository(pool: &PgPool, embedder: &dyn Embedder, vector_index: &PgVectorIndex, repo_id: RepoId, expected_sha: &str) -> common::Result<usize> {
    let mut rows: Vec<RequirementRow> = Vec::new();
    for _ in 0..20 {
        let source_sha: Option<String> = sqlx::query_scalar("SELECT source_sha FROM spec_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(pool)
            .await
            .map_err(|e| common::Error::Other(format!("failed to read the OpenSpec source revision: {e}")))?;
        match source_sha.as_deref() {
            None => tokio::time::sleep(Duration::from_millis(500)).await,
            Some(sha) if sha == expected_sha => {
                rows = sqlx::query_as::<_, RequirementRow>(
                    "SELECT r.id, c.capability_key, r.requirement_key, r.name, r.text, s.source_sha \
                     FROM spec_requirement r \
                     JOIN spec_capability c ON c.id = r.capability_id \
                     JOIN spec_source s ON s.repo_id = r.repo_id \
                     WHERE r.repo_id = $1 ORDER BY r.position",
                )
                .bind(repo_id.as_uuid())
                .fetch_all(pool)
                .await
                .map_err(|e| common::Error::Other(format!("failed to read projected OpenSpec requirements: {e}")))?;
                break;
            }
            Some(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    if rows.is_empty() {
        return Err(common::Error::Other(format!("OpenSpec projection did not reach pushed revision {expected_sha}")));
    }

    let mut pending = Vec::with_capacity(rows.len());
    for row in rows {
        if !vector_index
            .projection_is_current(PROJECTION_SPEC_REQUIREMENTS, repo_id, &row.0.to_string(), Some(&row.5), None, embedder.model_id())
            .await?
        {
            pending.push(row);
        }
    }
    let pending_count = pending.len();
    for batch in pending.chunks(EMBEDDING_BATCH_SIZE) {
        let passages: Vec<String> = batch.iter().map(|(_, capability, key, name, text, _)| embedding_text(capability, key, name, text)).collect();
        let embeddings = embedder.embed(&passages).await?;
        if embeddings.len() != batch.len() {
            return Err(common::Error::Other("embedder returned a different number of vectors for OpenSpec requirements".to_string()));
        }
        for ((requirement_id, capability, key, name, text, source_sha), embedding) in batch.iter().zip(embeddings) {
            vector_index
                .upsert_spec_requirement_embedding(*requirement_id, repo_id, capability, key, name, text, source_sha, embedder.model_id(), &embedding)
                .await?;
        }
    }
    Ok(pending_count)
}

pub(crate) async fn index(pool: &PgPool, git_backend: &dyn GitBackend, embedder: &dyn Embedder, vector_index: &PgVectorIndex, payload: &[u8]) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    let repo_id = match Uuid::parse_str(&event.repo) {
        Ok(id) => RepoId::new(id),
        Err(e) => return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {e}")),
    };
    let is_default = match is_default_branch(git_backend, repo_id, &event.r#ref).await {
        Ok(value) => value,
        Err(e) => return HandlerOutcome::Retry(format!("failed to resolve the default branch for {repo_id}: {e}")),
    };
    if !is_default {
        return HandlerOutcome::Handled;
    }
    let new_oid = match common::Oid::new(event.new.clone()) {
        Ok(oid) => oid,
        Err(e) => return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a valid oid: {e}")),
    };
    match git_backend.list_tree(repo_id, new_oid, "openspec/specs").await {
        Ok(Some(_)) => {}
        Ok(None) => return HandlerOutcome::Handled,
        Err(e) => return HandlerOutcome::Retry(format!("failed to inspect OpenSpec tree for {repo_id}: {e}")),
    }
    match index_repository(pool, embedder, vector_index, repo_id, &event.new).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!("failed to index OpenSpec requirements for {repo_id}: {e}")),
    }
}

/// Backfills already-projected requirements after a restart without delaying
/// health or HTTP startup.
pub async fn backfill_all_repositories(metadata: Arc<dyn MetadataRepository>, pool: PgPool, embedder: Arc<dyn Embedder>, vector_index: Arc<PgVectorIndex>, progress: Arc<SweepProgress>) -> usize {
    let Ok(repo_ids) = metadata.list_all_repository_ids().await else {
        progress.set_repositories_total(0);
        return 0;
    };
    progress.set_repositories_total(repo_ids.len());
    let mut total = 0;
    for repo_id in repo_ids {
        let _step = progress.repository_step();
        let source_sha: Option<String> = sqlx::query_scalar("SELECT source_sha FROM spec_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&pool)
            .await
            .unwrap_or(None);
        if let Some(source_sha) = source_sha {
            if let Ok(count) = index_repository(&pool, embedder.as_ref(), vector_index.as_ref(), repo_id, &source_sha).await {
                total += count;
            }
        }
    }
    total
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::embedding_text;

    #[test]
    fn requirement_passage_contains_stable_context() {
        assert_eq!(
            embedding_text("session-authentication", "REQ-AUTH-001", "Expired sessions are rejected", "The system rejects expired sessions."),
            "passage: OpenSpec requirement session-authentication REQ-AUTH-001 Expired sessions are rejected\nThe system rejects expired sessions."
        );
    }
}
