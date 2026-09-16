//! Immutable checkpoint metadata for cold agent recovery.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointState {
    Pending,
    Published,
    Corrupt,
    Expired,
}

impl CheckpointState {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Published => "PUBLISHED",
            Self::Corrupt => "CORRUPT",
            Self::Expired => "EXPIRED",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "PENDING" => Ok(Self::Pending),
            "PUBLISHED" => Ok(Self::Published),
            "CORRUPT" => Ok(Self::Corrupt),
            "EXPIRED" => Ok(Self::Expired),
            other => Err(Error::Other(format!("unknown checkpoint state {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointArtifact {
    pub path: String,
    pub blob_key: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub file_mode: i32,
    pub is_deleted: bool,
    pub required: bool,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Checkpoint {
    pub id: Uuid,
    pub run_id: Uuid,
    pub task_id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub context_pack_id: Option<Uuid>,
    pub schema_version: i32,
    pub state: CheckpointState,
    pub manifest: Value,
    pub manifest_hash: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub artifacts: Vec<CheckpointArtifact>,
}

#[derive(Debug, Clone)]
pub struct NewCheckpoint {
    pub id: Uuid,
    pub run_id: Uuid,
    pub task_id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub context_pack_id: Option<Uuid>,
    pub schema_version: i32,
    pub state: CheckpointState,
    pub manifest: Value,
    pub manifest_hash: String,
    pub expires_at: DateTime<Utc>,
    pub artifacts: Vec<CheckpointArtifact>,
}

#[async_trait]
pub trait CheckpointRepository: Send + Sync {
    async fn create(&self, checkpoint: NewCheckpoint) -> Result<Checkpoint>;
    async fn get(&self, id: Uuid) -> Result<Checkpoint>;
    async fn list_for_run(&self, run_id: Uuid) -> Result<Vec<Checkpoint>>;
    async fn latest_published_for_task(&self, task_id: Uuid) -> Result<Option<Checkpoint>>;
}

pub struct PostgresCheckpointRepository {
    pool: PgPool,
}

impl PostgresCheckpointRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type CheckpointRow = (
    Uuid,
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    i32,
    String,
    Value,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
);
type ArtifactRow = (String, String, String, i64, i32, bool, bool, Option<String>);

async fn load_artifacts(pool: &PgPool, checkpoint_id: Uuid) -> Result<Vec<CheckpointArtifact>> {
    let rows: Vec<ArtifactRow> = sqlx::query_as(
        "SELECT path, blob_key, sha256, size_bytes, file_mode, is_deleted, required, content_type
         FROM agent_checkpoint_artifact WHERE checkpoint_id = $1 ORDER BY path",
    )
    .bind(checkpoint_id)
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read checkpoint artifacts: {error}")))?;
    Ok(rows
        .into_iter()
        .map(|row| CheckpointArtifact {
            path: row.0,
            blob_key: row.1,
            sha256: row.2,
            size_bytes: row.3,
            file_mode: row.4,
            is_deleted: row.5,
            required: row.6,
            content_type: row.7,
        })
        .collect())
}

fn row_to_checkpoint(row: CheckpointRow, artifacts: Vec<CheckpointArtifact>) -> Result<Checkpoint> {
    Ok(Checkpoint {
        id: row.0,
        run_id: row.1,
        task_id: row.2,
        workspace_id: row.3,
        context_pack_id: row.4,
        schema_version: row.5,
        state: CheckpointState::parse(&row.6)?,
        manifest: row.7,
        manifest_hash: row.8,
        created_at: row.9,
        expires_at: row.10,
        artifacts,
    })
}

#[async_trait]
impl CheckpointRepository for PostgresCheckpointRepository {
    async fn create(&self, checkpoint: NewCheckpoint) -> Result<Checkpoint> {
        let mut tx = self.pool.begin().await.map_err(|error| {
            Error::Other(format!("failed to begin checkpoint transaction: {error}"))
        })?;
        let row: CheckpointRow = sqlx::query_as(
            "INSERT INTO agent_checkpoint (id, run_id, task_id, workspace_id, context_pack_id, schema_version, state, manifest, manifest_hash, expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
             RETURNING id, run_id, task_id, workspace_id, context_pack_id, schema_version, state, manifest, manifest_hash, created_at, expires_at",
        )
        .bind(checkpoint.id)
        .bind(checkpoint.run_id)
        .bind(checkpoint.task_id)
        .bind(checkpoint.workspace_id)
        .bind(checkpoint.context_pack_id)
        .bind(checkpoint.schema_version)
        .bind(checkpoint.state.as_str())
        .bind(checkpoint.manifest)
        .bind(checkpoint.manifest_hash)
        .bind(checkpoint.expires_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to create checkpoint: {error}")))?;

        for artifact in &checkpoint.artifacts {
            sqlx::query(
                "INSERT INTO agent_checkpoint_artifact (checkpoint_id, path, blob_key, sha256, size_bytes, file_mode, is_deleted, required, content_type)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(checkpoint.id)
            .bind(&artifact.path)
            .bind(&artifact.blob_key)
            .bind(&artifact.sha256)
            .bind(artifact.size_bytes)
            .bind(artifact.file_mode)
            .bind(artifact.is_deleted)
            .bind(artifact.required)
            .bind(&artifact.content_type)
            .execute(&mut *tx)
            .await
            .map_err(|error| Error::Other(format!("failed to create checkpoint artifact: {error}")))?;
        }
        tx.commit().await.map_err(|error| {
            Error::Other(format!("failed to publish checkpoint metadata: {error}"))
        })?;
        row_to_checkpoint(row, checkpoint.artifacts)
    }

    async fn get(&self, id: Uuid) -> Result<Checkpoint> {
        let row: CheckpointRow = sqlx::query_as(
            "SELECT id, run_id, task_id, workspace_id, context_pack_id, schema_version, state, manifest, manifest_hash, created_at, expires_at
             FROM agent_checkpoint WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read checkpoint: {error}")))?
        .ok_or_else(|| Error::NotFound(format!("checkpoint {id}")))?;
        let artifacts = load_artifacts(&self.pool, id).await?;
        row_to_checkpoint(row, artifacts)
    }

    async fn latest_published_for_task(&self, task_id: Uuid) -> Result<Option<Checkpoint>> {
        let row: Option<CheckpointRow> = sqlx::query_as(
             "SELECT id, run_id, task_id, workspace_id, context_pack_id, schema_version, state, manifest, manifest_hash, created_at, expires_at
             FROM agent_checkpoint WHERE task_id = $1 AND state = 'PUBLISHED' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read latest published checkpoint: {error}")))?;
        match row {
            Some(row) => Ok(Some(row_to_checkpoint(
                row.clone(),
                load_artifacts(&self.pool, row.0).await?,
            )?)),
            None => Ok(None),
        }
    }

    async fn list_for_run(&self, run_id: Uuid) -> Result<Vec<Checkpoint>> {
        let rows: Vec<CheckpointRow> = sqlx::query_as(
            "SELECT id, run_id, task_id, workspace_id, context_pack_id, schema_version, state, manifest, manifest_hash, created_at, expires_at
             FROM agent_checkpoint WHERE run_id = $1 ORDER BY created_at DESC, id DESC",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to list checkpoints: {error}")))?;
        let mut checkpoints = Vec::with_capacity(rows.len());
        for row in rows {
            checkpoints.push(row_to_checkpoint(row.clone(), load_artifacts(&self.pool, row.0).await?)?);
        }
        Ok(checkpoints)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CheckpointArtifact, CheckpointRepository, CheckpointState, NewCheckpoint,
        PostgresCheckpointRepository,
    };
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn checkpoint_round_trips_manifest_and_all_artifact_kinds() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("checkpoint-{repo_id}"))
            .bind(format!("/tmp/checkpoint-{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject) VALUES ($1, $2, 'checkpoint', 'test')")
            .bind(task_id)
            .bind(repo_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness) VALUES ($1, $2, $3, 'test', 'agent', 'test')")
            .bind(run_id)
            .bind(repo_id)
            .bind(task_id)
            .execute(&pool)
            .await
            .unwrap();

        let checkpoint_id = Uuid::new_v4();
        let repository = PostgresCheckpointRepository::new(pool.clone());
        let created = repository
            .create(NewCheckpoint {
                id: checkpoint_id,
                run_id,
                task_id,
                workspace_id: None,
                context_pack_id: None,
                schema_version: 1,
                state: CheckpointState::Published,
                manifest: json!({"next_step": "verify", "source_sha": "abc"}),
                manifest_hash: "a".repeat(64),
                expires_at: chrono::Utc::now() + chrono::Duration::days(30),
                artifacts: vec![
                    CheckpointArtifact {
                        path: "new.txt".into(),
                        blob_key: "checkpoint/new.txt".into(),
                        sha256: "b".repeat(64),
                        size_bytes: 3,
                        file_mode: 0o100644,
                        is_deleted: false,
                        required: true,
                        content_type: Some("text/plain".into()),
                    },
                    CheckpointArtifact {
                        path: "removed.bin".into(),
                        blob_key: "checkpoint/removed.bin".into(),
                        sha256: "c".repeat(64),
                        size_bytes: 0,
                        file_mode: 0o100644,
                        is_deleted: true,
                        required: false,
                        content_type: None,
                    },
                ],
            })
            .await
            .unwrap();

        assert_eq!(repository.get(checkpoint_id).await.unwrap(), created);
        assert_eq!(
            repository.latest_published_for_task(task_id).await.unwrap(),
            Some(created)
        );
        let error =
            sqlx::query("UPDATE agent_checkpoint SET manifest_hash = 'changed' WHERE id = $1")
                .bind(checkpoint_id)
                .execute(&pool)
                .await
                .unwrap_err();
        assert!(error.to_string().contains("agent_checkpoint is immutable"));
    }
}
