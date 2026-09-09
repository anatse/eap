//! Semantic architecture-model indexer (GPT-10d / OpenSpec
//! `semantic-architecture-search`). Architecture elements are projected from
//! `architecture.yaml` and have their own stable IDs and source revision.

use crate::backfill_status::SweepProgress;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use common::{Oid, RepoId};
use git::GitBackend;
use intelligence::{Embedder, PgVectorIndex, PROJECTION_ARCHITECTURE_ELEMENTS};
use metadata::MetadataRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "semantic-architecture-indexer.dlq";
const GROUP_ID: &str = "semantic-architecture-indexer";
const EMBEDDING_BATCH_SIZE: usize = 32;

type ElementRow = (Uuid, Option<String>, String, String, String);

fn embedding_text(stable_id: Option<&str>, name: &str, kind: &str) -> String {
    format!(
        "passage: architecture element {} {name} {kind}",
        stable_id.unwrap_or("")
    )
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
        .unwrap_or_else(|e| {
            panic!("failed to create the semantic-architecture-indexer consumer: {e}")
        });
    consumer
        .subscribe(&[events::REPOSITORY_UPDATED_TOPIC])
        .expect("failed to subscribe to repository updates for the semantic architecture indexer");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(
            consumer,
            &brokers,
            DLQ_TOPIC.to_string(),
            MAX_RETRIES,
            move |_topic, payload, _attempt| {
                let db_pool = db_pool.clone();
                let git_backend = git_backend.clone();
                let embedder = embedder.clone();
                let vector_index = vector_index.clone();
                async move {
                    index(
                        &db_pool,
                        git_backend.as_ref(),
                        &*embedder,
                        &vector_index,
                        &payload,
                    )
                    .await
                }
            },
        )
        .await;
    })
}

async fn index_repository(
    pool: &PgPool,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    repo_id: RepoId,
    expected_sha: &str,
) -> common::Result<usize> {
    let mut rows: Vec<ElementRow> = Vec::new();
    for _ in 0..20 {
        let source_sha: Option<String> =
            sqlx::query_scalar("SELECT source_sha FROM arch_source WHERE repo_id = $1")
                .bind(repo_id.as_uuid())
                .fetch_optional(pool)
                .await
                .map_err(|e| {
                    common::Error::Other(format!(
                        "failed to read the architecture source revision: {e}"
                    ))
                })?;
        match source_sha.as_deref() {
            None => tokio::time::sleep(Duration::from_millis(500)).await,
            Some(sha) if sha == expected_sha => {
                rows = sqlx::query_as::<_, ElementRow>(
                    "SELECT e.id, e.stable_id, e.name, e.kind, s.source_sha \
                     FROM arch_element e JOIN arch_source s ON s.repo_id = e.repo_id \
                     WHERE e.repo_id = $1 ORDER BY e.name",
                )
                .bind(repo_id.as_uuid())
                .fetch_all(pool)
                .await
                .map_err(|e| {
                    common::Error::Other(format!(
                        "failed to read projected architecture elements: {e}"
                    ))
                })?;
                break;
            }
            Some(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    if rows.is_empty() {
        return Err(common::Error::Other(format!(
            "architecture projection did not reach pushed revision {expected_sha}"
        )));
    }
    let mut pending = Vec::with_capacity(rows.len());
    for row in rows {
        if !vector_index
            .projection_is_current(PROJECTION_ARCHITECTURE_ELEMENTS, repo_id, &row.0.to_string(), Some(&row.4), None, embedder.model_id())
            .await?
        {
            pending.push(row);
        }
    }
    let pending_count = pending.len();
    for batch in pending.chunks(EMBEDDING_BATCH_SIZE) {
        let passages: Vec<String> = batch
            .iter()
            .map(|(_, stable_id, name, kind, _)| embedding_text(stable_id.as_deref(), name, kind))
            .collect();
        let embeddings = embedder.embed(&passages).await?;
        if embeddings.len() != batch.len() {
            return Err(common::Error::Other(
                "embedder returned a different number of vectors for architecture elements"
                    .to_string(),
            ));
        }
        for ((element_id, stable_id, name, kind, source_sha), embedding) in
            batch.iter().zip(embeddings)
        {
            vector_index
                .upsert_architecture_element_embedding(
                    *element_id,
                    repo_id,
                    stable_id.as_deref(),
                    name,
                    kind,
                    source_sha,
                    embedder.model_id(),
                    &embedding,
                )
                .await?;
        }
    }
    Ok(pending_count)
}

pub(crate) async fn index(
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    embedder: &dyn Embedder,
    vector_index: &PgVectorIndex,
    payload: &[u8],
) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(e) => {
            return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}"))
        }
    };
    let repo_id = match Uuid::parse_str(&event.repo) {
        Ok(id) => RepoId::new(id),
        Err(e) => {
            return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {e}"))
        }
    };
    let is_default = match is_default_branch(git_backend, repo_id, &event.r#ref).await {
        Ok(value) => value,
        Err(e) => {
            return HandlerOutcome::Retry(format!(
                "failed to resolve the default branch for {repo_id}: {e}"
            ))
        }
    };
    if !is_default {
        return HandlerOutcome::Handled;
    }
    let new_oid = match Oid::new(event.new.clone()) {
        Ok(oid) => oid,
        Err(e) => {
            return HandlerOutcome::Poison(format!("RepositoryUpdated.new is not a valid oid: {e}"))
        }
    };
    match git_backend
        .read_blob_at_path(repo_id, new_oid, "architecture.yaml")
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => return HandlerOutcome::Handled,
        Err(e) => {
            return HandlerOutcome::Retry(format!(
                "failed to inspect architecture.yaml for {repo_id}: {e}"
            ))
        }
    }
    match index_repository(pool, embedder, vector_index, repo_id, &event.new).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(e) => HandlerOutcome::Retry(format!(
            "failed to index architecture elements for {repo_id}: {e}"
        )),
    }
}

/// Backfills existing architecture projections after restart.
pub async fn backfill_all_repositories(
    metadata: Arc<dyn MetadataRepository>,
    pool: PgPool,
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
        let source_sha: Option<String> =
            sqlx::query_scalar("SELECT source_sha FROM arch_source WHERE repo_id = $1")
                .bind(repo_id.as_uuid())
                .fetch_optional(&pool)
                .await
                .unwrap_or(None);
        if let Some(source_sha) = source_sha {
            if let Ok(count) = index_repository(
                &pool,
                embedder.as_ref(),
                vector_index.as_ref(),
                repo_id,
                &source_sha,
            )
            .await
            {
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
    fn architecture_passage_keeps_stable_id_and_kind() {
        assert_eq!(
            embedding_text(Some("ARCH-SESSION"), "Session Authentication", "container"),
            "passage: architecture element ARCH-SESSION Session Authentication container"
        );
    }
}
