//! How long the detailed run journal is kept and how it is deleted (`agent-images-and-run-journal` D11, REQ-ARJ-004).
//!
//! An entry has two halves, the body in the object store and the row in the index. Deleting the row first would leave a body nothing can
//! ever find again, so the body goes first and the row only after the store said it is gone; a body that could not be removed keeps its row
//! and is tried again at the next sweep. Switching the setting off deletes nothing: the term of the organization keeps running.

use crate::state::AppState;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

const BATCH_SIZE: i64 = 200;
/// Safety bound for one "delete all": a journal that large is finished by the next call, not held in one request.
const MAX_BATCHES_PER_CALL: usize = 500;

type EntryKey = (Uuid, i32, String);

/// Removes the bodies of the given entries and then, for those the store removed, their rows. Returns how many entries are gone.
async fn remove_entries(pool: &PgPool, blobs: &Arc<dyn storage::BlobStore>, entries: Vec<EntryKey>) -> Result<u64, sqlx::Error> {
    let mut removed = 0;
    for (run_id, seq, blob_key) in entries {
        if let Err(error) = blobs.delete(&blob_key).await {
            // The body is still there (or the store cannot say): the row stays, so the entry is still found and removed next time.
            tracing::warn!(%error, %run_id, seq, "journal body could not be removed; its index row is kept for the next sweep");
            continue;
        }
        removed += sqlx::query("DELETE FROM agent_run_journal_entry WHERE run_id = $1 AND seq = $2").bind(run_id).bind(seq).execute(pool).await?.rows_affected();
    }
    Ok(removed)
}

/// One bounded batch of entries older than the term of their organization (`organization.agent_run_journal_retention_days`).
/// Every server node may run it: removing a body and a row twice is harmless.
pub async fn purge_expired(pool: &PgPool, blobs: &Arc<dyn storage::BlobStore>) -> Result<u64, sqlx::Error> {
    let expired: Vec<EntryKey> = sqlx::query_as(
        "SELECT e.run_id, e.seq, e.blob_key
           FROM agent_run_journal_entry e
           JOIN agent_run r ON r.id = e.run_id
           JOIN repository repo ON repo.id = r.repo_id
           JOIN organization o ON o.id = repo.org_id
          WHERE e.recorded_at < now() - make_interval(days => o.agent_run_journal_retention_days)
          ORDER BY e.recorded_at
          LIMIT $1",
    )
    .bind(BATCH_SIZE)
    .fetch_all(pool)
    .await?;
    remove_entries(pool, blobs, expired).await
}

/// "Delete journals" (REQ-ARJ-004): every journal entry of every run of the organization, bodies and rows; the runs stay. Returns how many.
pub async fn purge_organization(pool: &PgPool, blobs: &Arc<dyn storage::BlobStore>, org_id: Uuid) -> Result<u64, sqlx::Error> {
    let mut total = 0;
    for _ in 0..MAX_BATCHES_PER_CALL {
        let batch: Vec<EntryKey> = sqlx::query_as(
            "SELECT e.run_id, e.seq, e.blob_key
               FROM agent_run_journal_entry e
               JOIN agent_run r ON r.id = e.run_id
               JOIN repository repo ON repo.id = r.repo_id
              WHERE repo.org_id = $1
              ORDER BY e.run_id, e.seq
              LIMIT $2",
        )
        .bind(org_id)
        .bind(BATCH_SIZE)
        .fetch_all(pool)
        .await?;
        if batch.is_empty() {
            break;
        }
        let removed = remove_entries(pool, blobs, batch).await?;
        total += removed;
        if removed == 0 {
            // Nothing in the batch could be removed (the store is down): stop instead of asking the same rows again.
            break;
        }
    }
    Ok(total)
}

pub fn spawn_scheduler(state: &AppState, interval: Duration) -> tokio::task::JoinHandle<()> {
    let (pool, blobs) = (state.db_pool.clone(), state.blob_store.clone());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            match purge_expired(&pool, &blobs).await {
                Ok(0) => tracing::debug!("run journal retention sweep found nothing expired"),
                Ok(removed) => tracing::info!(removed, "removed run journal entries older than their organization's term"),
                Err(error) => tracing::error!(%error, "run journal retention sweep failed; entries are kept for retry"),
            }
        }
    })
}
