use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct SyncAttempt {
    pub id: Uuid,
    pub direction: String,
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub updated_refs: serde_json::Value,
    pub rejected_refs: serde_json::Value,
    pub error: Option<String>,
    pub duration_ms: Option<i64>,
}

pub async fn start(pool: &PgPool, mirror_id: Uuid, direction: &str) -> sqlx::Result<Uuid> {
    sqlx::query_scalar("INSERT INTO mirror_sync_attempt (mirror_id, direction, status) VALUES ($1, $2, 'running') RETURNING id")
        .bind(mirror_id)
        .bind(direction)
        .fetch_one(pool)
        .await
}

pub async fn finish(
    pool: &PgPool,
    attempt_id: Uuid,
    status: &str,
    updated_refs: &[String],
    rejected_refs: &[String],
    error: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE mirror_sync_attempt SET status = $2, finished_at = now(), \
         updated_refs = $3, rejected_refs = $4, error = $5, \
         duration_ms = (extract(epoch FROM (now() - started_at)) * 1000)::bigint WHERE id = $1",
    )
    .bind(attempt_id)
    .bind(status)
    .bind(serde_json::to_value(updated_refs).expect("string slices serialize"))
    .bind(serde_json::to_value(rejected_refs).expect("string slices serialize"))
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list(pool: &PgPool, mirror_id: Uuid, limit: i64) -> sqlx::Result<Vec<SyncAttempt>> {
    sqlx::query_as::<_, SyncAttempt>(
        "SELECT id, direction, status, started_at, finished_at, updated_refs, rejected_refs, error, duration_ms \
         FROM mirror_sync_attempt WHERE mirror_id = $1 ORDER BY started_at DESC LIMIT $2",
    )
    .bind(mirror_id)
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await
}

pub async fn prune(pool: &PgPool) -> sqlx::Result<u64> {
    let result = sqlx::query("DELETE FROM mirror_sync_attempt WHERE COALESCE(finished_at, started_at) < now() - interval '90 days'").execute(pool).await?;
    Ok(result.rows_affected())
}
