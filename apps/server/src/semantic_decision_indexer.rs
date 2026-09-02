//! Semantic indexer for ADR-like `decision_record` rows (GPT-10e / OpenSpec
//! `semantic-decision-search`). Decisions are platform metadata rather than
//! Git blobs, so writes are indexed synchronously by the MCP tool and this
//! module backfills rows after a restart.

use intelligence::{Embedder, PgVectorIndex, PROJECTION_DECISIONS};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const EMBEDDING_BATCH_SIZE: usize = 32;

type DecisionRow = (
    Uuid,
    Uuid,
    String,
    String,
    Option<String>,
    Option<Uuid>,
    String,
    chrono::DateTime<chrono::Utc>,
);

pub(crate) fn embedding_text(title: &str, body: &str) -> String {
    format!("passage: decision record {title}\n{body}")
}

/// Re-embeds all decision records using the currently configured model. This
/// is intentionally asynchronous at startup and idempotent by
/// `(decision_id, model_id)`.
pub async fn backfill_all(
    pool: PgPool,
    embedder: Arc<dyn Embedder>,
    vector_index: Arc<PgVectorIndex>,
) -> usize {
    let rows: Vec<DecisionRow> = match sqlx::query_as(
        "SELECT id, repo_id, title, body, commit_sha, mr_id, author_kind, created_at \
         FROM decision_record ORDER BY created_at",
    )
    .fetch_all(&pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "semantic decision backfill could not read decision records");
            return 0;
        }
    };

    let mut pending = Vec::with_capacity(rows.len());
    for row in rows {
        if !vector_index
            .projection_is_current(PROJECTION_DECISIONS, common::RepoId::new(row.1), &row.0.to_string(), row.4.as_deref(), None, embedder.model_id())
            .await
            .unwrap_or(false)
        {
            pending.push(row);
        }
    }

    let mut indexed = 0;
    for batch in pending.chunks(EMBEDDING_BATCH_SIZE) {
        let passages: Vec<String> = batch
            .iter()
            .map(|(_, _, title, body, _, _, _, _)| embedding_text(title, body))
            .collect();
        let embeddings = match embedder.embed(&passages).await {
            Ok(embeddings) if embeddings.len() == batch.len() => embeddings,
            Ok(embeddings) => {
                tracing::warn!(expected = batch.len(), actual = embeddings.len(), "semantic decision backfill received an unexpected vector count");
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "semantic decision backfill embedding failed");
                continue;
            }
        };
        for ((decision_id, repo_id, title, body, commit_sha, mr_id, author_kind, created_at), embedding) in batch.iter().zip(embeddings) {
            if let Err(error) = vector_index
                .upsert_decision_record_embedding(
                    *decision_id,
                    common::RepoId::new(*repo_id),
                    title,
                    body,
                    commit_sha.as_deref(),
                    *mr_id,
                    author_kind,
                    *created_at,
                    embedder.model_id(),
                    &embedding,
                )
                .await
            {
                tracing::warn!(%error, decision_id = %decision_id, "semantic decision backfill upsert failed");
            } else {
                indexed += 1;
            }
        }
    }
    indexed
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::embedding_text;

    #[test]
    fn decision_passage_keeps_title_and_body() {
        assert_eq!(
            embedding_text("Use session expiry", "Reject stale sessions at the gateway."),
            "passage: decision record Use session expiry\nReject stale sessions at the gateway."
        );
    }
}
