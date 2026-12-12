//! Durable task bindings for each managed AI review process stage.
use async_trait::async_trait;
use common::{Error, Result};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewProcessTaskKind {
    Reviewer,
    Supervisor,
}

impl AiReviewProcessTaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reviewer => "reviewer",
            Self::Supervisor => "supervisor",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "reviewer" => Ok(Self::Reviewer),
            "supervisor" => Ok(Self::Supervisor),
            other => Err(Error::Other(format!(
                "unknown AI review process task kind {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewProcessTask {
    pub review_run_id: Uuid,
    pub stage: i16,
    pub stage_id: Option<Uuid>,
    pub kind: AiReviewProcessTaskKind,
    pub position: i16,
    pub profile_id: Uuid,
    pub agent_task_id: Uuid,
    pub result_body: Option<String>,
}

type ProcessTaskRow = (
    Uuid,
    i16,
    Option<Uuid>,
    String,
    i16,
    Uuid,
    Uuid,
    Option<String>,
);

#[async_trait]
pub trait AiReviewProcessTaskRepository: Send + Sync {
    async fn ensure_block(&self, run_id: Uuid, path: &[i32]) -> Result<(String, Option<i32>)>;
    async fn set_block_status(
        &self,
        run_id: Uuid,
        path: &[i32],
        status: &str,
        selected_case: Option<i32>,
    ) -> Result<()>;
    async fn bind_task(&self, task: &AiReviewProcessTask) -> Result<AiReviewProcessTask>;
    async fn task_for_agent_task(&self, agent_task_id: Uuid)
    -> Result<Option<AiReviewProcessTask>>;
    async fn list_stage(&self, run_id: Uuid, stage: i16) -> Result<Vec<AiReviewProcessTask>>;
    async fn record_result(&self, task_id: Uuid, body: &str) -> Result<AiReviewProcessTask>;
    async fn advance_stage(&self, run_id: Uuid, expected: i16) -> Result<bool>;
}

pub struct PostgresAiReviewProcessTaskRepository {
    pool: PgPool,
}

impl PostgresAiReviewProcessTaskRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn row_by_task(&self, agent_task_id: Uuid) -> Result<Option<AiReviewProcessTask>> {
        let row: Option<ProcessTaskRow> = sqlx::query_as(
            "SELECT review_run_id, stage, stage_id, kind, position, profile_id, agent_task_id, result_body \
             FROM ai_review_process_task WHERE agent_task_id = $1",
        )
        .bind(agent_task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review process task: {error}")))?;
        row.map(parse_row).transpose()
    }
}

fn parse_row(row: ProcessTaskRow) -> Result<AiReviewProcessTask> {
    Ok(AiReviewProcessTask {
        review_run_id: row.0,
        stage: row.1,
        stage_id: row.2,
        kind: AiReviewProcessTaskKind::parse(&row.3)?,
        position: row.4,
        profile_id: row.5,
        agent_task_id: row.6,
        result_body: row.7,
    })
}

#[async_trait]
impl AiReviewProcessTaskRepository for PostgresAiReviewProcessTaskRepository {
    async fn ensure_block(&self, run_id: Uuid, path: &[i32]) -> Result<(String, Option<i32>)> {
        let block = sqlx::query_as("INSERT INTO ai_review_block_task (run_id, block_path, status) VALUES ($1, $2, 'pending') ON CONFLICT (run_id, block_path) DO UPDATE SET updated_at = now() RETURNING status, selected_case")
            .bind(run_id).bind(path).fetch_one(&self.pool).await.map_err(|error| Error::Other(format!("failed to ensure AI review block state: {error}")))?;
        Ok(block)
    }

    async fn set_block_status(
        &self,
        run_id: Uuid,
        path: &[i32],
        status: &str,
        selected_case: Option<i32>,
    ) -> Result<()> {
        if !matches!(
            status,
            "pending" | "running" | "done" | "skipped" | "failed"
        ) {
            return Err(Error::InvalidInput(format!(
                "unknown AI review block status {status}"
            )));
        }
        let updated = sqlx::query("INSERT INTO ai_review_block_task (run_id, block_path, status, selected_case) VALUES ($1, $2, $3, $4) ON CONFLICT (run_id, block_path) DO UPDATE SET status = EXCLUDED.status, selected_case = COALESCE(ai_review_block_task.selected_case, EXCLUDED.selected_case), updated_at = now() WHERE EXCLUDED.selected_case IS NULL OR ai_review_block_task.selected_case IS NULL OR ai_review_block_task.selected_case = EXCLUDED.selected_case")
            .bind(run_id).bind(path).bind(status).bind(selected_case).execute(&self.pool).await.map_err(|error| Error::Other(format!("failed to update AI review block state: {error}")))?;
        if updated.rows_affected() == 0 {
            return Err(Error::Conflict(
                "AI review branch selection changed after it was persisted".to_owned(),
            ));
        }
        Ok(())
    }

    async fn bind_task(&self, task: &AiReviewProcessTask) -> Result<AiReviewProcessTask> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        let active: bool = sqlx::query_scalar(
            "SELECT state IN ('queued', 'running') FROM ai_review_run WHERE id = $1 FOR UPDATE",
        )
        .bind(task.review_run_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to lock the parent review run: {error}")))?;
        if !active {
            crate::agent_task::cancel_review_tasks(&mut tx, &[task.agent_task_id]).await?;
            tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
            return Err(Error::Conflict("the parent AI review run has ended".to_owned()));
        }
        sqlx::query(
            "INSERT INTO ai_review_process_task (review_run_id, stage, stage_id, kind, position, profile_id, agent_task_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (review_run_id, stage, kind, position) DO NOTHING",
        )
        .bind(task.review_run_id)
        .bind(task.stage)
        .bind(task.stage_id)
        .bind(task.kind.as_str())
        .bind(task.position)
        .bind(task.profile_id)
        .bind(task.agent_task_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to bind AI review process task: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        let bound = self
            .task_for_agent_task(task.agent_task_id)
            .await?
            .ok_or_else(|| Error::Other("bound AI review process task disappeared".to_owned()))?;
        if bound.review_run_id != task.review_run_id
            || bound.stage != task.stage
            || bound.stage_id != task.stage_id
            || bound.kind != task.kind
            || bound.position != task.position
            || bound.profile_id != task.profile_id
        {
            return Err(Error::Conflict(
                "AI review process task identity is already bound differently".to_owned(),
            ));
        }
        Ok(bound)
    }

    async fn task_for_agent_task(
        &self,
        agent_task_id: Uuid,
    ) -> Result<Option<AiReviewProcessTask>> {
        self.row_by_task(agent_task_id).await
    }

    async fn list_stage(&self, run_id: Uuid, stage: i16) -> Result<Vec<AiReviewProcessTask>> {
        let rows: Vec<ProcessTaskRow> = sqlx::query_as(
            "SELECT review_run_id, stage, stage_id, kind, position, profile_id, agent_task_id, result_body \
             FROM ai_review_process_task WHERE review_run_id = $1 AND stage = $2 \
             ORDER BY (kind = 'supervisor'), position",
        )
        .bind(run_id)
        .bind(stage)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| {
            Error::Other(format!("failed to list AI review process tasks: {error}"))
        })?;
        rows.into_iter().map(parse_row).collect()
    }

    async fn record_result(&self, task_id: Uuid, body: &str) -> Result<AiReviewProcessTask> {
        if body.trim().is_empty() {
            return Err(Error::InvalidInput(
                "the reviewer result must not be empty".to_owned(),
            ));
        }
        sqlx::query(
            "UPDATE ai_review_process_task SET result_body = $2, completed_at = now() WHERE agent_task_id = $1",
        )
        .bind(task_id)
        .bind(body)
        .execute(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to record AI review process result: {error}")))?;
        self.task_for_agent_task(task_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("AI review process task {task_id}")))
    }

    async fn advance_stage(&self, run_id: Uuid, expected: i16) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE ai_review_run SET current_stage = current_stage + 1, updated_at = now() \
             WHERE id = $1 AND current_stage = $2 AND state = 'running'",
        )
        .bind(run_id)
        .bind(expected)
        .execute(&self.pool)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to advance AI review process stage: {error}"
            ))
        })?
        .rows_affected();
        Ok(affected == 1)
    }
}

/// Stable task ids let the drain retry after creating a task but before binding it.
pub fn deterministic_process_task_id(
    run_id: Uuid,
    stage: i16,
    kind: AiReviewProcessTaskKind,
    position: i16,
) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(run_id.as_bytes());
    digest.update(stage.to_be_bytes());
    digest.update(kind.as_str().as_bytes());
    digest.update(position.to_be_bytes());
    let hash = digest.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}
