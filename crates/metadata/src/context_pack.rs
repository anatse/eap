//! Immutable, content-addressed context manifests for Agent Runs (Pilot PT-3).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct ContextPack {
    pub id: Uuid,
    pub run_id: Uuid,
    pub repo_id: RepoId,
    pub source_sha: String,
    pub manifest: Value,
    pub manifest_hash: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewContextPack {
    pub id: Uuid,
    pub run_id: Uuid,
    pub repo_id: RepoId,
    pub source_sha: String,
    pub manifest: Value,
    pub manifest_hash: String,
}

#[async_trait]
pub trait ContextPackRepository: Send + Sync {
    async fn create(&self, pack: NewContextPack) -> Result<ContextPack>;
    async fn get(&self, id: Uuid) -> Result<ContextPack>;
    async fn get_for_run(&self, run_id: Uuid) -> Result<ContextPack>;
}

pub struct PostgresContextPackRepository {
    pool: PgPool,
}

impl PostgresContextPackRepository {
    pub fn new(pool: PgPool) -> Self { Self { pool } }
}

type Row = (Uuid, Uuid, Uuid, String, Value, String, DateTime<Utc>);

fn row_to_pack(row: Row) -> ContextPack {
    ContextPack { id: row.0, run_id: row.1, repo_id: RepoId::new(row.2), source_sha: row.3, manifest: row.4, manifest_hash: row.5, created_at: row.6 }
}

const COLUMNS: &str = "id, run_id, repo_id, source_sha, manifest, manifest_hash, created_at";

#[async_trait]
impl ContextPackRepository for PostgresContextPackRepository {
    async fn create(&self, pack: NewContextPack) -> Result<ContextPack> {
        let query = format!("INSERT INTO context_pack (id, run_id, repo_id, source_sha, manifest, manifest_hash) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {COLUMNS}");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(pack.id).bind(pack.run_id).bind(pack.repo_id.as_uuid())
            .bind(pack.source_sha).bind(pack.manifest).bind(pack.manifest_hash)
            .fetch_one(&self.pool).await
            .map_err(|e| Error::Other(format!("failed to create context pack: {e}")))?;
        Ok(row_to_pack(row))
    }

    async fn get(&self, id: Uuid) -> Result<ContextPack> {
        let query = format!("SELECT {COLUMNS} FROM context_pack WHERE id = $1");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await
            .map_err(|e| Error::Other(format!("failed to read context pack: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("context pack {id}")))?;
        Ok(row_to_pack(row))
    }

    async fn get_for_run(&self, run_id: Uuid) -> Result<ContextPack> {
        let query = format!("SELECT {COLUMNS} FROM context_pack WHERE run_id = $1");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(run_id).fetch_optional(&self.pool).await
            .map_err(|e| Error::Other(format!("failed to read context pack for run: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("context pack for run {run_id}")))?;
        Ok(row_to_pack(row))
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextPackRepository, NewContextPack, PostgresContextPackRepository};
    use common::RepoId;
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn immutable_pack_round_trips_by_id_and_run() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        let run_id = Uuid::new_v4();
        let pack_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("context-pack-{repo_id}"))
            .bind(format!("/tmp/context-pack-{repo_id}"))
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness) VALUES ($1, $2, 'agent-test', 'agent', 'test')")
            .bind(run_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        let repository = PostgresContextPackRepository::new(pool);
        let created = repository.create(NewContextPack {
            id: pack_id, run_id, repo_id, source_sha: "a".repeat(40),
            manifest: json!({"schema_version": 1, "retrieval_results": []}),
            manifest_hash: "b".repeat(64),
        }).await.unwrap();
        assert_eq!(repository.get(pack_id).await.unwrap(), created);
        assert_eq!(repository.get_for_run(run_id).await.unwrap(), created);
    }
}
