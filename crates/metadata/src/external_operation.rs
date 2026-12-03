//! Durable intent and reconciliation journal for external side effects
//! (`agent-work-continuity` task 2.5, REQ-AWC-005), extended by task 2.6
//! (REQ-AWC-006) with the bounded-reconciliation schedule for an Agent
//! Run that released its own environment while waiting on one.
//!
//! Deliberately its own small enum, not a re-export of
//! `agent_controller_core::ExternalOperationStatus` -- this crate is the
//! core platform's own metadata layer and should not pick up a
//! dependency on that optional subsystem's own domain crate just to
//! share six string constants. The *pure* reconcile-decision logic
//! (`ExternalOperation::reconcile`/`accept_callback`) stays living in
//! `agent_controller_core`; `apps/server` (which may depend on either
//! lib freely, being a binary) is where the two meet.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalOperationStatus {
    IntentRecorded,
    Submitted,
    Unknown,
    Succeeded,
    Failed,
    Blocked,
}

impl ExternalOperationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IntentRecorded => "intent_recorded",
            Self::Submitted => "submitted",
            Self::Unknown => "unknown",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "intent_recorded" => Ok(Self::IntentRecorded),
            "submitted" => Ok(Self::Submitted),
            "unknown" => Ok(Self::Unknown),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "blocked" => Ok(Self::Blocked),
            other => Err(Error::Other(format!("unknown external_operation status {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalOperation {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub task_id: Option<Uuid>,
    pub operation_id: String,
    pub dedup_key: String,
    pub scope: String,
    pub permission: String,
    pub params_digest: String,
    pub status: ExternalOperationStatus,
    pub external_job_id: Option<String>,
    pub provenance: Option<String>,
    pub callback_token_hash: Option<String>,
    pub callback_token_expires_at: Option<DateTime<Utc>>,
    pub callback_token_used_at: Option<DateTime<Utc>>,
    /// task 2.6: the one Agent Run (and the checkpoint it should resume
    /// from) waiting on this operation's own resolution. `None` for an
    /// operation nobody is parked on -- 2.5's own original scope.
    pub waiting_run_id: Option<Uuid>,
    pub waiting_checkpoint_id: Option<Uuid>,
    pub reconcile_attempts: i32,
    pub next_reconcile_at: Option<DateTime<Utc>>,
    pub reconcile_deadline_at: Option<DateTime<Utc>>,
    /// Stops *new* reconciliation attempts; never forces `status` to a
    /// terminal value -- D3's own rule that a cancelled wait must not be
    /// confused with a cancelled external side effect.
    pub cancelled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait ExternalOperationRepository: Send + Sync {
    /// Records intent before any network request is made (D3's own
    /// ordering: scope, permission, params digest, operation id and
    /// dedup key all durable first).
    #[allow(clippy::too_many_arguments)]
    async fn record_intent(
        &self,
        id: Uuid,
        repo_id: RepoId,
        task_id: Option<Uuid>,
        operation_id: &str,
        dedup_key: &str,
        scope: &str,
        permission: &str,
        params_digest: &str,
        callback_token_hash: Option<&str>,
        callback_token_expires_at: Option<DateTime<Utc>>,
    ) -> Result<ExternalOperation>;

    async fn get(&self, repo_id: RepoId, operation_id: &str) -> Result<ExternalOperation>;

    async fn consume_callback_token(&self, repo_id: RepoId, operation_id: &str, token_hash: &str, now: DateTime<Utc>) -> Result<ExternalOperation>;

    /// `agent-work-continuity` task 2.7 (REQ-AWC-009): the concrete
    /// object a `waiting_external` Agent Run is actually parked on, so a
    /// caller can show *which* external operation is blocking it rather
    /// than a bare "blocked" badge. `None` for a run that was never
    /// parked, or whose wait has already ended (`wait`/`cancel` link and
    /// unlink this on the operation's own side, not the run's).
    async fn find_by_waiting_run(&self, run_id: Uuid) -> Result<Option<ExternalOperation>>;

    /// Links the operation to the run/checkpoint waiting on it and
    /// starts the bounded reconciliation schedule.
    async fn mark_waiting(
        &self,
        repo_id: RepoId,
        operation_id: &str,
        waiting_run_id: Uuid,
        waiting_checkpoint_id: Uuid,
        next_reconcile_at: DateTime<Utc>,
        reconcile_deadline_at: DateTime<Utc>,
    ) -> Result<ExternalOperation>;

    async fn set_status(
        &self,
        repo_id: RepoId,
        operation_id: &str,
        status: ExternalOperationStatus,
        external_job_id: Option<&str>,
        provenance: Option<&str>,
    ) -> Result<ExternalOperation>;

    /// Every row still worth waking: linked to a waiting run, not
    /// cancelled, not yet terminal, and due (`next_reconcile_at <= now`).
    async fn due_for_reconciliation(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<ExternalOperation>>;

    /// Records one more bounded-reconciliation attempt. `next_reconcile_at
    /// = None` means no further attempt is scheduled (the caller has
    /// already decided this row is done retrying, via deadline or
    /// attempt limit).
    async fn record_reconcile_attempt(&self, repo_id: RepoId, operation_id: &str, next_reconcile_at: Option<DateTime<Utc>>) -> Result<ExternalOperation>;

    /// Stops future reconciliation without touching `status`.
    async fn cancel(&self, repo_id: RepoId, operation_id: &str) -> Result<ExternalOperation>;
}

pub struct PostgresExternalOperationRepository {
    pool: PgPool,
}

impl PostgresExternalOperationRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    repo_id: Uuid,
    task_id: Option<Uuid>,
    operation_id: String,
    dedup_key: String,
    scope: String,
    permission: String,
    params_digest: String,
    status: String,
    external_job_id: Option<String>,
    provenance: Option<String>,
    callback_token_hash: Option<String>,
    callback_token_expires_at: Option<DateTime<Utc>>,
    callback_token_used_at: Option<DateTime<Utc>>,
    waiting_run_id: Option<Uuid>,
    waiting_checkpoint_id: Option<Uuid>,
    reconcile_attempts: i32,
    next_reconcile_at: Option<DateTime<Utc>>,
    reconcile_deadline_at: Option<DateTime<Utc>>,
    cancelled_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn row_to_operation(row: Row) -> Result<ExternalOperation> {
    Ok(ExternalOperation {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        task_id: row.task_id,
        operation_id: row.operation_id,
        dedup_key: row.dedup_key,
        scope: row.scope,
        permission: row.permission,
        params_digest: row.params_digest,
        status: ExternalOperationStatus::parse(&row.status)?,
        external_job_id: row.external_job_id,
        provenance: row.provenance,
        callback_token_hash: row.callback_token_hash,
        callback_token_expires_at: row.callback_token_expires_at,
        callback_token_used_at: row.callback_token_used_at,
        waiting_run_id: row.waiting_run_id,
        waiting_checkpoint_id: row.waiting_checkpoint_id,
        reconcile_attempts: row.reconcile_attempts,
        next_reconcile_at: row.next_reconcile_at,
        reconcile_deadline_at: row.reconcile_deadline_at,
        cancelled_at: row.cancelled_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

const COLUMNS: &str = "id, repo_id, task_id, operation_id, dedup_key, scope, permission, params_digest, status, external_job_id, provenance, \
                       callback_token_hash, callback_token_expires_at, callback_token_used_at, waiting_run_id, waiting_checkpoint_id, reconcile_attempts, next_reconcile_at, reconcile_deadline_at, cancelled_at, created_at, updated_at";

#[async_trait]
impl ExternalOperationRepository for PostgresExternalOperationRepository {
    async fn record_intent(
        &self,
        id: Uuid,
        repo_id: RepoId,
        task_id: Option<Uuid>,
        operation_id: &str,
        dedup_key: &str,
        scope: &str,
        permission: &str,
        params_digest: &str,
        callback_token_hash: Option<&str>,
        callback_token_expires_at: Option<DateTime<Utc>>,
    ) -> Result<ExternalOperation> {
        let query = format!(
            "INSERT INTO external_operation (id, repo_id, task_id, operation_id, dedup_key, scope, permission, params_digest, status) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'intent_recorded') RETURNING {COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(repo_id.as_uuid())
            .bind(task_id)
            .bind(operation_id)
            .bind(dedup_key)
            .bind(scope)
            .bind(permission)
            .bind(params_digest)
            .bind(callback_token_hash)
            .bind(callback_token_expires_at)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_operation(row)
    }

    async fn consume_callback_token(&self, repo_id: RepoId, operation_id: &str, token_hash: &str, now: DateTime<Utc>) -> Result<ExternalOperation> {
        let query = format!(
            "UPDATE external_operation SET callback_token_used_at = $4, updated_at = now()              WHERE repo_id = $1 AND operation_id = $2 AND callback_token_hash = $3                AND callback_token_used_at IS NULL AND callback_token_expires_at > $4
             RETURNING {COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(operation_id)
            .bind(token_hash)
            .bind(now)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .ok_or_else(|| Error::Forbidden("invalid, expired, or already-used callback token".to_string()))?;
        row_to_operation(row)
    }

    async fn get(&self, repo_id: RepoId, operation_id: &str) -> Result<ExternalOperation> {
        let query = format!("SELECT {COLUMNS} FROM external_operation WHERE repo_id = $1 AND operation_id = $2");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(operation_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .ok_or_else(|| Error::NotFound(format!("no external operation {operation_id:?} on this repository")))?;
        row_to_operation(row)
    }

    async fn find_by_waiting_run(&self, run_id: Uuid) -> Result<Option<ExternalOperation>> {
        let query = format!("SELECT {COLUMNS} FROM external_operation WHERE waiting_run_id = $1");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row.map(row_to_operation).transpose()
    }

    async fn mark_waiting(
        &self,
        repo_id: RepoId,
        operation_id: &str,
        waiting_run_id: Uuid,
        waiting_checkpoint_id: Uuid,
        next_reconcile_at: DateTime<Utc>,
        reconcile_deadline_at: DateTime<Utc>,
    ) -> Result<ExternalOperation> {
        let query = format!(
            "UPDATE external_operation SET waiting_run_id = $3, waiting_checkpoint_id = $4, next_reconcile_at = $5, reconcile_deadline_at = $6, updated_at = now() \
             WHERE repo_id = $1 AND operation_id = $2 RETURNING {COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(operation_id)
            .bind(waiting_run_id)
            .bind(waiting_checkpoint_id)
            .bind(next_reconcile_at)
            .bind(reconcile_deadline_at)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .ok_or_else(|| Error::NotFound(format!("no external operation {operation_id:?} on this repository")))?;
        row_to_operation(row)
    }

    async fn set_status(
        &self,
        repo_id: RepoId,
        operation_id: &str,
        status: ExternalOperationStatus,
        external_job_id: Option<&str>,
        provenance: Option<&str>,
    ) -> Result<ExternalOperation> {
        let query = format!(
            "UPDATE external_operation SET status = $3, external_job_id = COALESCE($4, external_job_id), provenance = COALESCE($5, provenance), updated_at = now() \
             WHERE repo_id = $1 AND operation_id = $2 RETURNING {COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(operation_id)
            .bind(status.as_str())
            .bind(external_job_id)
            .bind(provenance)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .ok_or_else(|| Error::NotFound(format!("no external operation {operation_id:?} on this repository")))?;
        row_to_operation(row)
    }

    async fn due_for_reconciliation(&self, now: DateTime<Utc>, limit: i64) -> Result<Vec<ExternalOperation>> {
        let query = format!(
            "SELECT {COLUMNS} FROM external_operation \
             WHERE waiting_run_id IS NOT NULL AND cancelled_at IS NULL AND status IN ('submitted', 'unknown') AND next_reconcile_at <= $1 \
             ORDER BY next_reconcile_at ASC LIMIT $2"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(now).bind(limit).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_operation).collect()
    }

    async fn record_reconcile_attempt(&self, repo_id: RepoId, operation_id: &str, next_reconcile_at: Option<DateTime<Utc>>) -> Result<ExternalOperation> {
        let query = format!(
            "UPDATE external_operation SET reconcile_attempts = reconcile_attempts + 1, next_reconcile_at = $3, updated_at = now() \
             WHERE repo_id = $1 AND operation_id = $2 RETURNING {COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(operation_id)
            .bind(next_reconcile_at)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .ok_or_else(|| Error::NotFound(format!("no external operation {operation_id:?} on this repository")))?;
        row_to_operation(row)
    }

    async fn cancel(&self, repo_id: RepoId, operation_id: &str) -> Result<ExternalOperation> {
        let query = format!(
            "UPDATE external_operation SET cancelled_at = now(), next_reconcile_at = NULL, updated_at = now() \
             WHERE repo_id = $1 AND operation_id = $2 RETURNING {COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(operation_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .ok_or_else(|| Error::NotFound(format!("no external operation {operation_id:?} on this repository")))?;
        row_to_operation(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, SubsecRound};

    async fn make_repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        repo_id
    }

    /// A real, FK-satisfying (run, checkpoint) pair to link a waiting
    /// operation to -- `waiting_run_id`/`waiting_checkpoint_id` are real
    /// foreign keys, not bare UUIDs a test can fabricate.
    async fn make_waiting_run_and_checkpoint(pool: &PgPool, repo_id: RepoId) -> (Uuid, Uuid) {
        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject) VALUES ($1, $2, 'waiting', 'test')")
            .bind(task_id)
            .bind(repo_id.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status) VALUES ($1, $2, $3, 'test', 'agent', 'test', 'waiting_external')")
            .bind(run_id)
            .bind(repo_id.as_uuid())
            .bind(task_id)
            .execute(pool)
            .await
            .unwrap();
        let checkpoint_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_checkpoint (id, run_id, task_id, schema_version, state, manifest, manifest_hash) VALUES ($1, $2, $3, 1, 'PUBLISHED', '{}', 'x')")
            .bind(checkpoint_id)
            .bind(run_id)
            .bind(task_id)
            .execute(pool)
            .await
            .unwrap();
        (run_id, checkpoint_id)
    }

    #[tokio::test]
    async fn intent_round_trips_and_starts_in_intent_recorded() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresExternalOperationRepository::new(pool);

        let op = repo.record_intent(Uuid::new_v4(), repo_id, None, "op-1", "dedup-1", "dev", "deploy", "sha256:abc", None, None).await.unwrap();
        assert_eq!(op.status, ExternalOperationStatus::IntentRecorded);
        assert!(op.waiting_run_id.is_none());

        let fetched = repo.get(repo_id, "op-1").await.unwrap();
        assert_eq!(fetched, op);
    }

    #[tokio::test]
    async fn marking_waiting_links_the_run_and_starts_the_schedule() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresExternalOperationRepository::new(pool.clone());
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-1", "dedup-1", "dev", "deploy", "sha256:abc", None, None).await.unwrap();
        repo.set_status(repo_id, "op-1", ExternalOperationStatus::Submitted, Some("job-9"), Some("op-1")).await.unwrap();

        let (run_id, checkpoint_id) = make_waiting_run_and_checkpoint(&pool, repo_id).await;
        let now = Utc::now();
        let waiting = repo.mark_waiting(repo_id, "op-1", run_id, checkpoint_id, now + Duration::seconds(30), now + Duration::hours(1)).await.unwrap();
        assert_eq!(waiting.waiting_run_id, Some(run_id));
        assert_eq!(waiting.waiting_checkpoint_id, Some(checkpoint_id));
        assert_eq!(waiting.status, ExternalOperationStatus::Submitted);
    }

    #[tokio::test]
    async fn find_by_waiting_run_returns_the_operation_a_run_is_parked_on_and_none_otherwise() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresExternalOperationRepository::new(pool.clone());
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-1", "dedup-1", "dev", "deploy", "sha256:abc", None, None).await.unwrap();
        let (run_id, checkpoint_id) = make_waiting_run_and_checkpoint(&pool, repo_id).await;

        assert_eq!(repo.find_by_waiting_run(run_id).await.unwrap(), None, "a run not yet parked on anything must not be matched by an unrelated row");

        let now = Utc::now();
        repo.mark_waiting(repo_id, "op-1", run_id, checkpoint_id, now + Duration::seconds(30), now + Duration::hours(1)).await.unwrap();
        let found = repo.find_by_waiting_run(run_id).await.unwrap().expect("the run is now parked on op-1");
        assert_eq!(found.operation_id, "op-1");
        assert_eq!(found.waiting_run_id, Some(run_id));

        let other_run_id = Uuid::new_v4();
        assert_eq!(repo.find_by_waiting_run(other_run_id).await.unwrap(), None, "an unrelated run id must never match another run's own operation");
    }

    #[tokio::test]
    async fn due_for_reconciliation_only_returns_waiting_uncancelled_rows_past_their_own_schedule() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresExternalOperationRepository::new(pool.clone());
        let now = Utc::now();

        // Due: waiting, submitted, past its own next_reconcile_at.
        let (due_run, due_checkpoint) = make_waiting_run_and_checkpoint(&pool, repo_id).await;
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-due", "dedup-due", "dev", "deploy", "sha256:a", None, None).await.unwrap();
        repo.set_status(repo_id, "op-due", ExternalOperationStatus::Submitted, None, None).await.unwrap();
        repo.mark_waiting(repo_id, "op-due", due_run, due_checkpoint, now - Duration::seconds(1), now + Duration::hours(1)).await.unwrap();

        // Not due yet.
        let (future_run, future_checkpoint) = make_waiting_run_and_checkpoint(&pool, repo_id).await;
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-future", "dedup-future", "dev", "deploy", "sha256:b", None, None).await.unwrap();
        repo.set_status(repo_id, "op-future", ExternalOperationStatus::Submitted, None, None).await.unwrap();
        repo.mark_waiting(repo_id, "op-future", future_run, future_checkpoint, now + Duration::hours(1), now + Duration::hours(2)).await.unwrap();

        // No one is waiting on it -- 2.5's own original, un-parked shape.
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-unwaited", "dedup-unwaited", "dev", "deploy", "sha256:c", None, None).await.unwrap();

        // Due by schedule but cancelled.
        let (cancelled_run, cancelled_checkpoint) = make_waiting_run_and_checkpoint(&pool, repo_id).await;
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-cancelled", "dedup-cancelled", "dev", "deploy", "sha256:d", None, None).await.unwrap();
        repo.set_status(repo_id, "op-cancelled", ExternalOperationStatus::Submitted, None, None).await.unwrap();
        repo.mark_waiting(repo_id, "op-cancelled", cancelled_run, cancelled_checkpoint, now - Duration::seconds(1), now + Duration::hours(1)).await.unwrap();
        repo.cancel(repo_id, "op-cancelled").await.unwrap();

        // Global query (the controller polls across every repository it
        // manages); filter to this test's own repo before asserting, so a
        // concurrently running test's own due row on the shared test
        // database can never flip this assertion.
        let due = repo.due_for_reconciliation(now, 1000).await.unwrap();
        let due_here: Vec<&str> = due.iter().filter(|o| o.repo_id == repo_id).map(|o| o.operation_id.as_str()).collect();
        assert_eq!(due_here, vec!["op-due"]);
    }

    #[tokio::test]
    async fn recording_a_reconcile_attempt_increments_the_counter_and_moves_the_schedule() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresExternalOperationRepository::new(pool.clone());
        let now = Utc::now();
        let (run_id, checkpoint_id) = make_waiting_run_and_checkpoint(&pool, repo_id).await;
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-1", "dedup-1", "dev", "deploy", "sha256:a", None, None).await.unwrap();
        repo.set_status(repo_id, "op-1", ExternalOperationStatus::Submitted, None, None).await.unwrap();
        repo.mark_waiting(repo_id, "op-1", run_id, checkpoint_id, now, now + Duration::hours(1)).await.unwrap();

        // Postgres timestamptz is microsecond-precision; truncate before
        // comparing, or a nanosecond-precision `now()` never round-trips equal.
        let next = (now + Duration::seconds(60)).trunc_subsecs(6);
        let after = repo.record_reconcile_attempt(repo_id, "op-1", Some(next)).await.unwrap();
        assert_eq!(after.reconcile_attempts, 1);
        assert_eq!(after.next_reconcile_at, Some(next));

        let stopped = repo.record_reconcile_attempt(repo_id, "op-1", None).await.unwrap();
        assert_eq!(stopped.reconcile_attempts, 2);
        assert_eq!(stopped.next_reconcile_at, None);
    }

    #[tokio::test]
    async fn cancelling_stops_scheduling_but_never_touches_status() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresExternalOperationRepository::new(pool.clone());
        let now = Utc::now();
        let (run_id, checkpoint_id) = make_waiting_run_and_checkpoint(&pool, repo_id).await;
        repo.record_intent(Uuid::new_v4(), repo_id, None, "op-1", "dedup-1", "dev", "deploy", "sha256:a", None, None).await.unwrap();
        repo.set_status(repo_id, "op-1", ExternalOperationStatus::Submitted, None, None).await.unwrap();
        repo.mark_waiting(repo_id, "op-1", run_id, checkpoint_id, now, now + Duration::hours(1)).await.unwrap();

        let cancelled = repo.cancel(repo_id, "op-1").await.unwrap();
        assert!(cancelled.cancelled_at.is_some());
        assert_eq!(cancelled.status, ExternalOperationStatus::Submitted, "D3: cancelling the wait must never declare the external side effect itself cancelled");
        assert!(cancelled.next_reconcile_at.is_none());

        // `due_for_reconciliation` is deliberately global (the controller
        // polls across every repository it manages, not one at a time),
        // so on a shared test database a concurrently running test's own
        // due row is a real possibility here -- assert this test's own
        // row is absent, not that the whole list is empty.
        let due = repo.due_for_reconciliation(now + Duration::hours(2), 1000).await.unwrap();
        assert!(!due.iter().any(|o| o.operation_id == "op-1" && o.repo_id == repo_id), "cancelled op-1 must not be due: {due:?}");
    }
}
