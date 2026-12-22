//! Durable validation execution identity and principal quota (REQ-VAL-001/004).

use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{DynSystemParams, VALIDATION_DISPATCHER_MAX_ACTIVE, evidence};

/// Return the Kubernetes Job name assigned to one durable execution.
pub fn validation_job_name(execution_id: Uuid) -> String {
    format!("agent-validate-{}", execution_id.simple())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationExecution {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub subject: String,
    pub agent_run_id: Option<Uuid>,
    pub implementation_sha: String,
    pub manifest: Value,
    pub manifest_sha256: String,
    pub idempotency_key: String,
    pub runner: String,
    pub status: String,
    pub stage: String,
    pub current_task_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub deadline_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct NewValidationExecution {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub subject: String,
    pub agent_run_id: Option<Uuid>,
    pub implementation_sha: String,
    pub manifest: Value,
    pub idempotency_key: String,
    pub runner: String,
    pub deadline_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationExecutionReservation {
    pub execution: ValidationExecution,
    pub created: bool,
}


#[derive(Debug, Clone, PartialEq)]
pub struct ValidationExecutionLease {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub subject: String,
    pub agent_run_id: Option<Uuid>,
    pub implementation_sha: String,
    pub manifest: Value,
    pub lease_token: Uuid,
    pub runner: String,
}

#[derive(sqlx::FromRow)]
struct LeaseRow {
    id: Uuid,
    repo_id: Uuid,
    subject: String,
    agent_run_id: Option<Uuid>,
    implementation_sha: String,
    manifest: Value,
    lease_token: Uuid,
    runner: String,
}

impl From<LeaseRow> for ValidationExecutionLease {
    fn from(row: LeaseRow) -> Self {
        Self {
            id: row.id,
            repo_id: RepoId::new(row.repo_id),
            subject: row.subject,
            agent_run_id: row.agent_run_id,
            implementation_sha: row.implementation_sha,
            manifest: row.manifest,
            lease_token: row.lease_token,
            runner: row.runner,
        }
    }
}

#[derive(sqlx::FromRow)]
struct ExecutionRow {
    id: Uuid,
    repo_id: Uuid,
    subject: String,
    agent_run_id: Option<Uuid>,
    implementation_sha: String,
    manifest: Value,
    manifest_sha256: String,
    idempotency_key: String,
    runner: String,
    status: String,
    stage: String,
    current_task_id: Option<String>,
    created_at: DateTime<Utc>,
    deadline_at: Option<DateTime<Utc>>,
}

impl From<ExecutionRow> for ValidationExecution {
    fn from(row: ExecutionRow) -> Self {
        Self {
            id: row.id,
            repo_id: RepoId::new(row.repo_id),
            subject: row.subject,
            agent_run_id: row.agent_run_id,
            implementation_sha: row.implementation_sha,
            manifest: row.manifest,
            manifest_sha256: row.manifest_sha256,
            idempotency_key: row.idempotency_key,
            runner: row.runner,
            status: row.status,
            stage: row.stage,
            current_task_id: row.current_task_id,
            created_at: row.created_at,
            deadline_at: row.deadline_at,
        }
    }
}

/// What a reader sees of one execution (durable-validation-runtime REQ-VAL-002): its state and times, never the manifest, the
/// Job identity or the clone URL.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ValidationExecutionSummary {
    pub id: Uuid,
    pub implementation_sha: String,
    pub agent_run_id: Option<Uuid>,
    pub runner: String,
    pub status: String,
    pub stage: String,
    pub current_task_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub deadline_at: Option<DateTime<Utc>>,
}

/// Trusted verification evidence bound to one execution record (EE-1 task 1.2,
/// REQ-UVE-001/002). The manifest is stored verbatim with its sha256 binding;
/// the four result properties are stored separately, honestly.
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationManifestRow {
    pub execution_id: Uuid,
    pub candidate_sha: String,
    pub manifest: Value,
    pub manifest_sha256: String,
    pub completeness: bool,
    pub authenticity: bool,
    pub provenance: bool,
    pub independence_residual: String,
}

/// Outcome of storing one execution's verification evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationStoreOutcome {
    /// First store for this execution.
    Stored,
    /// The identical binding already exists.
    AlreadyStored,
    /// A different manifest or a conflicting attempt outcome exists; nothing
    /// was overwritten.
    Conflict,
}

/// What `request_cancel` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    /// It was queued: it is `cancelled` now.
    Cancelled,
    /// A dispatcher holds it: it stops the Job and finishes the execution.
    Cancelling,
    /// It had ended already, with this status; nothing changed.
    AlreadyFinished(String),
}

/// One execution with the diagnostics stored so far (empty while it runs, the bounded log once it ended).
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationExecutionView {
    pub summary: ValidationExecutionSummary,
    pub logs: String,
    /// The durable full-log binding in BlobStore (`None` for executions that
    /// ended before the collection correction, and while a Job is running).
    pub log_blob: Option<ValidationExecutionLogBlob>,
}

/// The durable full-log binding of one execution (EE-1 collection
/// correction): the complete, secret-masked collected output lives in
/// BlobStore under `key`, bound by digest and size; diagnostics in the row
/// stay bounded and are display-only.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ValidationExecutionLogBlob {
    pub key: String,
    pub sha256: String,
    pub size: i64,
}

pub struct PostgresValidationExecutionRepository {
    pool: PgPool,
}

impl PostgresValidationExecutionRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Persist execution identity and reserve one principal slot atomically.
    /// A retry with the same key and manifest returns the original row.
    pub async fn reserve(
        &self,
        input: NewValidationExecution,
        max_active_per_principal: i32,
    ) -> Result<ValidationExecutionReservation> {
        validate_input(&input, max_active_per_principal)?;
        let manifest_sha256 = manifest_sha256(&input.manifest)?;
        let mut tx = self.pool.begin().await.map_err(db_error)?;

        if let Some(existing) = find_by_key(&mut tx, input.repo_id, &input.subject, &input.idempotency_key).await? {
            return finish_existing(tx, existing, &input, &manifest_sha256, true).await;
        }

        sqlx::query(
            "INSERT INTO validation_execution_quota (principal_id, active_count, max_active) \
             VALUES ($1, 0, $2) ON CONFLICT (principal_id) DO NOTHING",
        )
        .bind(&input.subject)
        .bind(max_active_per_principal)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

        // Lock the principal row before recounting. This serializes reservations for one principal,
        // while the count repairs stale counters left by pre-fix terminal executions.
        sqlx::query("SELECT principal_id FROM validation_execution_quota WHERE principal_id = $1 FOR UPDATE")
            .bind(&input.subject)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM validation_execution WHERE subject = $1 AND status IN ('queued', 'preparing', 'running', 'cancelling')",
        )
        .bind(&input.subject)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE validation_execution_quota SET active_count = $2, max_active = $3, updated_at = now() WHERE principal_id = $1",
        )
        .bind(&input.subject)
        .bind(i32::try_from(active_count).map_err(|_| Error::Other("validation execution count exceeds integer range".into()))?)
        .bind(max_active_per_principal)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

        let reserved: Option<i32> = sqlx::query_scalar(
            "UPDATE validation_execution_quota SET active_count = active_count + 1, updated_at = now() \
             WHERE principal_id = $1 AND active_count < $2 RETURNING active_count",
        )
        .bind(&input.subject)
        .bind(max_active_per_principal)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;

        if reserved.is_none() {
            if let Some(existing) = find_by_key(&mut tx, input.repo_id, &input.subject, &input.idempotency_key).await? {
                return finish_existing(tx, existing, &input, &manifest_sha256, true).await;
            }
            return Err(Error::Conflict(format!(
                "validation execution quota reached for principal {:?}",
                input.subject
            )));
        }

        let inserted: Option<ExecutionRow> = sqlx::query_as(
            "INSERT INTO validation_execution \
             (id, repo_id, subject, agent_run_id, implementation_sha, manifest, manifest_sha256, idempotency_key, runner, deadline_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT DO NOTHING \
             RETURNING id, repo_id, subject, agent_run_id, implementation_sha, manifest, manifest_sha256, idempotency_key, runner, status, stage, current_task_id, created_at, deadline_at",
        )
        .bind(input.id)
        .bind(input.repo_id.as_uuid())
        .bind(&input.subject)
        .bind(input.agent_run_id)
        .bind(&input.implementation_sha)
        .bind(&input.manifest)
        .bind(&manifest_sha256)
        .bind(&input.idempotency_key)
        .bind(&input.runner)
        .bind(input.deadline_at)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;

        if let Some(row) = inserted {
            // Publish the execution and its fenced workload ownership together.
            if let Some(workloads) = input.manifest.get("acceptance_workloads").filter(|value| !value.is_null()) {
                let expected: Vec<(String, i32)> = serde_json::from_value(workloads.clone())
                    .map_err(|error| Error::InvalidInput(format!("invalid acceptance workloads: {error}")))?;
                let (hashes, attempts): (Vec<_>, Vec<_>) = expected.into_iter().unzip();
                let advanced = sqlx::query(
                    "UPDATE verification_workload_intent i SET state = 'queued', updated_at = now()
                     FROM unnest($3::text[], $4::int[]) AS workload(hash, attempt)
                     WHERE i.repo_id = $1 AND i.candidate_sha = $2 AND i.workload_hash = workload.hash
                       AND i.attempt = workload.attempt AND i.state = 'planned'",
                )
                .bind(input.repo_id.as_uuid())
                .bind(&input.implementation_sha)
                .bind(&hashes)
                .bind(&attempts)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                if advanced.rows_affected() != hashes.len() as u64 {
                    return Err(Error::Conflict("acceptance workload ownership changed before execution was reserved".into()));
                }
            }
            tx.commit().await.map_err(db_error)?;
            return Ok(ValidationExecutionReservation { execution: row.into(), created: true });
        }

        sqlx::query(
            "UPDATE validation_execution_quota SET active_count = active_count - 1, updated_at = now() \
             WHERE principal_id = $1 AND active_count > 0",
        )
        .bind(&input.subject)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        // EE-1 task 1.3: the reservation may collide on the deterministic
        // workload execution id of another principal, not on this principal's
        // idempotency key — either way it is the same durable execution.
        let existing = find_by_id(&mut tx, input.id)
            .await?
            .or(find_by_key(&mut tx, input.repo_id, &input.subject, &input.idempotency_key).await?)
            .ok_or_else(|| Error::Other("idempotent validation execution disappeared during reservation".into()))?;
        let workload_deduplicated = existing.subject != input.subject;
        finish_existing(tx, existing, &input, &manifest_sha256, !workload_deduplicated).await
    }

    /// Claim one known execution under the cluster-wide validation dispatch limit.
    pub async fn claim(
        &self,
        id: Uuid,
        lease_seconds: i64,
    ) -> Result<Option<ValidationExecutionLease>> {
        if !(1..=3600).contains(&lease_seconds) {
            return Err(Error::InvalidInput("validation dispatcher lease must be 1 to 3600 seconds".into()));
        }
        let max_active = DynSystemParams::new(self.pool.clone())
            .integer(VALIDATION_DISPATCHER_MAX_ACTIVE, 3)
            .await;
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('validation-execution-dispatch', 0))")
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM validation_execution WHERE status IN ('preparing', 'running', 'cancelling')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        let row_state = sqlx::query_as::<_, (String, bool)>(
            "SELECT status, COALESCE(lease_expires_at, '-infinity'::timestamptz) <= now() FROM validation_execution WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        let can_claim = match row_state {
            Some((status, _)) if status == "queued" => active_count < i64::from(max_active),
            Some((status, expired)) if matches!(status.as_str(), "preparing" | "running" | "cancelling") => expired,
            _ => false,
        };
        if !can_claim {
            tx.commit().await.map_err(db_error)?;
            return Ok(None);
        }
        let lease_token = Uuid::new_v4();
        let row = sqlx::query_as::<_, LeaseRow>(
            "UPDATE validation_execution SET \
                 status = CASE WHEN status = 'queued' THEN 'preparing' ELSE status END, \
                 stage = CASE WHEN status = 'queued' THEN 'checkout' ELSE stage END, \
                 lease_token = $2, lease_expires_at = now() + ($3 * interval '1 second'), \
                 started_at = COALESCE(started_at, now()), updated_at = now() \
             WHERE id = $1 AND (status = 'queued' OR (status IN ('preparing', 'running', 'cancelling') \
                 AND COALESCE(lease_expires_at, '-infinity'::timestamptz) <= now())) \
             RETURNING id, repo_id, subject, agent_run_id, implementation_sha, manifest, lease_token, runner",
        )
        .bind(id)
        .bind(lease_token)
        .bind(lease_seconds)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(row.map(Into::into))
    }

    /// Atomically lease the oldest queued execution or reclaim an expired dispatcher lease.
    /// The advisory transaction lock makes the global active-count check shared across server pods.
    pub async fn claim_next(&self, lease_seconds: i64) -> Result<Option<ValidationExecutionLease>> {
        if !(1..=3600).contains(&lease_seconds) {
            return Err(Error::InvalidInput("validation dispatcher lease must be 1 to 3600 seconds".into()));
        }
        let max_active = DynSystemParams::new(self.pool.clone())
            .integer(VALIDATION_DISPATCHER_MAX_ACTIVE, 3)
            .await;
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('validation-execution-dispatch', 0))")
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        let active_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM validation_execution WHERE status IN ('preparing', 'running', 'cancelling')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        let allow_queued = active_count < i64::from(max_active);
        let lease_token = Uuid::new_v4();
        let row = sqlx::query_as::<_, LeaseRow>(
            "WITH candidate AS ( \
                 SELECT id FROM validation_execution \
                 WHERE (status = 'queued' AND $3) OR (status IN ('preparing', 'running', 'cancelling') AND COALESCE(lease_expires_at, '-infinity'::timestamptz) <= now()) \
                 ORDER BY CASE WHEN status = 'queued' THEN 1 ELSE 0 END, created_at, id FOR UPDATE SKIP LOCKED LIMIT 1 \
             ) \
             UPDATE validation_execution AS execution SET \
                 status = CASE WHEN execution.status = 'queued' THEN 'preparing' ELSE execution.status END, \
                 stage = CASE WHEN execution.status = 'queued' THEN 'checkout' ELSE execution.stage END, \
                 lease_token = $1, lease_expires_at = now() + ($2 * interval '1 second'), \
                 started_at = COALESCE(execution.started_at, now()), updated_at = now() \
             FROM candidate WHERE execution.id = candidate.id \
             RETURNING execution.id, execution.repo_id, execution.subject, execution.agent_run_id, \
                 execution.implementation_sha, execution.manifest, execution.lease_token, execution.runner",
        )
        .bind(lease_token)
        .bind(lease_seconds)
        .bind(allow_queued)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(row.map(Into::into))
    }

    /// Persist the deterministic Kubernetes identity before or after a create response.
    pub async fn record_job_identity(
        &self,
        id: Uuid,
        lease_token: Uuid,
        job_name: &str,
        job_uid: Option<&str>,
    ) -> Result<bool> {
        if job_name.is_empty() || job_name.len() > 63 {
            return Err(Error::InvalidInput("validation Job name must contain 1 to 63 bytes".into()));
        }
        sqlx::query(
            "UPDATE validation_execution SET job_name = $3, kubernetes_job_uid = COALESCE($4, kubernetes_job_uid), updated_at = now() \
             WHERE id = $1 AND lease_token = $2 AND status IN ('preparing', 'running', 'cancelling') AND lease_expires_at > now()",
        )
        .bind(id)
        .bind(lease_token)
        .bind(job_name)
        .bind(job_uid)
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(db_error)
    }

    /// The Job name an earlier dispatcher recorded for `id`, if it got as far as creating the Job. A dispatcher that takes over an
    /// execution uses it to tell "the Job was never created" from "the Job existed and is gone".
    pub async fn recorded_job_name(&self, id: Uuid) -> Result<Option<String>> {
        sqlx::query_scalar::<_, Option<String>>("SELECT job_name FROM validation_execution WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::NotFound(format!("validation execution {id}")))
    }

    /// Store bounded diagnostics and renew the lease while a Job is active.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_progress(
        &self,
        id: Uuid,
        lease_token: Uuid,
        status: &str,
        stage: &str,
        current_task_id: Option<&str>,
        diagnostics: &str,
        lease_seconds: i64,
    ) -> Result<bool> {
        if !matches!(status, "preparing" | "running" | "cancelling")
            || !matches!(stage, "checkout" | "service_preflight" | "running")
            || diagnostics.len() > 1_048_576
            || !(1..=3600).contains(&lease_seconds)
        {
            return Err(Error::InvalidInput("invalid validation progress update".into()));
        }
        sqlx::query(
            "UPDATE validation_execution SET status = CASE WHEN status = 'cancelling' THEN 'cancelling' ELSE $3 END, stage = $4, current_task_id = $5, diagnostics = $6, \
             lease_expires_at = now() + ($7 * interval '1 second'), updated_at = now() \
             WHERE id = $1 AND lease_token = $2 AND status IN ('preparing', 'running', 'cancelling') AND lease_expires_at > now()",
        )
        .bind(id)
        .bind(lease_token)
        .bind(status)
        .bind(stage)
        .bind(current_task_id)
        .bind(diagnostics)
        .bind(lease_seconds)
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(db_error)
    }

    /// Commit a terminal outcome once; a terminal record cannot be rewritten.
    pub async fn finish(
        &self,
        id: Uuid,
        lease_token: Uuid,
        status: &str,
        diagnostics: &str,
    ) -> Result<bool> {
        if !matches!(status, "succeeded" | "failed" | "cancelled" | "timed_out")
            || diagnostics.len() > 1_048_576
        {
            return Err(Error::InvalidInput("invalid validation terminal update".into()));
        }
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let terminal: Option<(String, Uuid, String, String)> = sqlx::query_as(
            "UPDATE validation_execution SET status = $3, stage = 'terminal', diagnostics = $4, \
             finished_at = now(), lease_token = NULL, lease_expires_at = NULL, updated_at = now() \
             WHERE id = $1 AND lease_token = $2 AND status IN ('preparing', 'running', 'cancelling') AND lease_expires_at > now() \
             RETURNING subject, repo_id, implementation_sha, manifest_sha256",
        )
        .bind(id)
        .bind(lease_token)
        .bind(status)
        .bind(diagnostics)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;

        if let Some((subject, repo_id, implementation_sha, manifest_sha256)) = &terminal {
            record_terminal(&mut tx, id, subject, *repo_id, implementation_sha, manifest_sha256, status).await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(terminal.is_some())
    }

    /// Store the trusted verification evidence of one terminal execution
    /// (EE-1 task 1.2, REQ-UVE-001/002): the integrity-bound manifest and one
    /// individual row per (identity, attempt). Terminal records are immutable:
    /// an existing identical binding is `AlreadyStored`, a differing one is
    /// `Conflict` (manifest modification); a conflicting outcome for an
    /// already-stored attempt key is never overwritten and is reported too.
    pub async fn store_verification_manifest(
        &self,
        row: &VerificationManifestRow,
    ) -> Result<VerificationStoreOutcome> {
        if !row
            .manifest_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit())
            || row.manifest_sha256.len() != 64
        {
            return Err(Error::InvalidInput("invalid verification manifest hash".into()));
        }
        let inserted = sqlx::query(
            "INSERT INTO verification_manifest (execution_id, candidate_sha, manifest, manifest_sha256, completeness, authenticity, provenance, independence_residual) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (execution_id) DO NOTHING",
        )
        .bind(row.execution_id)
        .bind(&row.candidate_sha)
        .bind(&row.manifest)
        .bind(&row.manifest_sha256)
        .bind(row.completeness)
        .bind(row.authenticity)
        .bind(row.provenance)
        .bind(&row.independence_residual)
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected())
        .map_err(db_error)?;

        if inserted == 0 {
            let existing: Option<(String, String)> = sqlx::query_as(
                "SELECT manifest_sha256, candidate_sha FROM verification_manifest WHERE execution_id = $1",
            )
            .bind(row.execution_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
            return match existing {
                Some((sha, candidate)) if sha == row.manifest_sha256 && candidate == row.candidate_sha => {
                    Ok(VerificationStoreOutcome::AlreadyStored)
                }
                _ => Ok(VerificationStoreOutcome::Conflict),
            };
        }

        let results = row
            .manifest
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for result in &results {
            let identity = result.get("identity").and_then(Value::as_str).unwrap_or("");
            let attempt = result.get("attempt").and_then(Value::as_i64).unwrap_or(0);
            let package = result.get("package").and_then(Value::as_str).unwrap_or("");
            let target = result.get("target").and_then(Value::as_str).unwrap_or("");
            let status = result.get("status").and_then(Value::as_str).unwrap_or("");
            let duration = result.get("duration_ms").and_then(Value::as_i64);
            if identity.is_empty() || attempt <= 0 || status.is_empty() {
                return Err(Error::InvalidInput("invalid verification result row".into()));
            }
            let attempt_i32 = i32::try_from(attempt).map_err(|_| Error::InvalidInput("invalid attempt".into()))?;
            let inserted = sqlx::query(
                "INSERT INTO verification_result (execution_id, identity, attempt, package, target, status, duration_ms, manifest_sha256) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 ON CONFLICT (execution_id, identity, attempt) DO NOTHING",
            )
            .bind(row.execution_id)
            .bind(identity)
            .bind(attempt_i32)
            .bind(package)
            .bind(target)
            .bind(status)
            .bind(duration)
            .bind(&row.manifest_sha256)
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected())
            .map_err(db_error)?;
            if inserted == 0 {
                let existing: Option<(String,)> = sqlx::query_as(
                    "SELECT status FROM verification_result WHERE execution_id = $1 AND identity = $2 AND attempt = $3",
                )
                .bind(row.execution_id)
                .bind(identity)
                .bind(attempt_i32)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
                if existing.is_some_and(|(stored,)| stored.as_str() != status) {
                    return Ok(VerificationStoreOutcome::Conflict);
                }
            }
        }
        Ok(VerificationStoreOutcome::Stored)
    }

    /// One execution of `repo_id` with its stored logs. An id that belongs to another repository is `NotFound`, so an id alone
    /// reveals nothing about an execution the reader may not see.
    pub async fn view_in_repo(&self, repo_id: RepoId, id: Uuid) -> Result<ValidationExecutionView> {
        let summary = sqlx::query_as::<_, ValidationExecutionSummary>(
            "SELECT id, implementation_sha, agent_run_id, runner, status, stage, current_task_id, created_at, started_at, finished_at, deadline_at FROM validation_execution WHERE id = $1 AND repo_id = $2",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Error::NotFound(format!("validation execution {id}")))?;
        let logs: String = sqlx::query_scalar("SELECT diagnostics FROM validation_execution WHERE id = $1 AND repo_id = $2")
            .bind(id)
            .bind(repo_id.as_uuid())
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)?;
        let log_blob = sqlx::query_as::<_, (String, String, i64)>(
            "SELECT log_blob_key, log_blob_sha256, log_blob_size FROM validation_execution WHERE id = $1 AND repo_id = $2 AND log_blob_key IS NOT NULL",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .map(|(key, sha256, size)| ValidationExecutionLogBlob { key, sha256, size });
        Ok(ValidationExecutionView { summary, logs, log_blob })
    }

    /// Bind the durable full-log blob of one execution (EE-1 collection
    /// correction). Idempotent: a retry with the same binding is a no-op; a
    /// different binding for a stored execution is refused — historical logs
    /// are never rewritten.
    pub async fn attach_execution_log(&self, id: Uuid, key: &str, sha256: &str, size: i64) -> Result<()> {
        if !sha256.chars().all(|c| c.is_ascii_hexdigit()) || sha256.len() != 64 || key.is_empty() || size < 0 {
            return Err(Error::InvalidInput("invalid validation execution log binding".into()));
        }
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let existing: Option<(Option<String>, Option<String>, Option<i64>)> =
            sqlx::query_as("SELECT log_blob_key, log_blob_sha256, log_blob_size FROM validation_execution WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        match existing {
            None => return Err(Error::NotFound(format!("validation execution {id}"))),
            Some((None, None, None)) => {
                sqlx::query("UPDATE validation_execution SET log_blob_key = $2, log_blob_sha256 = $3, log_blob_size = $4, updated_at = now() WHERE id = $1")
                    .bind(id)
                    .bind(key)
                    .bind(sha256)
                    .bind(size)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
            Some((existing_key, existing_sha, _)) if existing_key.as_deref() == Some(key) && existing_sha.as_deref() == Some(sha256) => {}
            Some(_) => return Err(Error::Conflict("validation execution log is already bound to a different blob".into())),
        }
        tx.commit().await.map_err(db_error)?;
        Ok(())
    }

    /// Ask for the end of an execution of `repo_id` (durable-validation-runtime 2.4). A queued one ends at once: nobody has leased it,
    /// so there is no Job to stop. A running one is marked `cancelling`; its dispatcher sees the mark, deletes the Job and finishes it as
    /// `cancelled`. Another repository's id is `NotFound`, like every read here.
    pub async fn request_cancel(&self, repo_id: RepoId, id: Uuid) -> Result<CancelOutcome> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let row: Option<(String, String, String, String)> = sqlx::query_as(
            "SELECT status, subject, implementation_sha, manifest_sha256 FROM validation_execution WHERE id = $1 AND repo_id = $2 FOR UPDATE",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        let Some((status, subject, implementation_sha, manifest_sha256)) = row else {
            return Err(Error::NotFound(format!("validation execution {id}")));
        };
        let outcome = match status.as_str() {
            "queued" => {
                sqlx::query("UPDATE validation_execution SET status = 'cancelled', stage = 'terminal', finished_at = now(), updated_at = now() WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                record_terminal(&mut tx, id, &subject, repo_id.as_uuid(), &implementation_sha, &manifest_sha256, "cancelled").await?;
                CancelOutcome::Cancelled
            }
            "preparing" | "running" => {
                sqlx::query("UPDATE validation_execution SET status = 'cancelling', updated_at = now() WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                CancelOutcome::Cancelling
            }
            "cancelling" => CancelOutcome::Cancelling,
            other => CancelOutcome::AlreadyFinished(other.to_owned()),
        };
        tx.commit().await.map_err(db_error)?;
        Ok(outcome)
    }

    /// Whether a person asked to stop this execution; the dispatcher polls it while the Job runs.
    pub async fn cancel_requested(&self, id: Uuid) -> Result<bool> {
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM validation_execution WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(status.as_deref() == Some("cancelling"))
    }

    /// The executions of any of `repo_ids` that check one of `shas`, newest first, without logs (durable-validation-runtime 2.4: the
    /// executions of a merge request are those that check its commits).
    pub async fn list_for_commits(&self, repo_ids: &[Uuid], shas: &[String], limit: i64) -> Result<Vec<ValidationExecutionSummary>> {
        if shas.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, ValidationExecutionSummary>(
            "SELECT id, implementation_sha, agent_run_id, runner, status, stage, current_task_id, created_at, started_at, finished_at, deadline_at FROM validation_execution WHERE repo_id = ANY($1) AND implementation_sha = ANY($2) ORDER BY created_at DESC, id DESC LIMIT $3",
        )
        .bind(repo_ids)
        .bind(shas)
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)
    }

    /// `(repo_id, id)` of the executions of any of `repo_ids` that check one of `shas` and have not ended.
    pub async fn active_for_commits(&self, repo_ids: &[Uuid], shas: &[String]) -> Result<Vec<(Uuid, Uuid)>> {
        if shas.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as(
            "SELECT repo_id, id FROM validation_execution WHERE repo_id = ANY($1) AND implementation_sha = ANY($2) AND status IN ('queued', 'preparing', 'running') ORDER BY created_at, id",
        )
        .bind(repo_ids)
        .bind(shas)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)
    }

    /// The executions of `repo_id`, newest first, without logs.
    pub async fn list_in_repo(&self, repo_id: RepoId, limit: i64) -> Result<Vec<ValidationExecutionSummary>> {
        sqlx::query_as::<_, ValidationExecutionSummary>(
            "SELECT id, implementation_sha, agent_run_id, runner, status, stage, current_task_id, created_at, started_at, finished_at, deadline_at FROM validation_execution WHERE repo_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2",
        )
        .bind(repo_id.as_uuid())
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)
    }

    pub async fn get(&self, id: Uuid) -> Result<ValidationExecution> {
        let row = sqlx::query_as::<_, ExecutionRow>(
            "SELECT id, repo_id, subject, agent_run_id, implementation_sha, manifest, manifest_sha256, idempotency_key, runner, status, stage, current_task_id, created_at, deadline_at \
             FROM validation_execution WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Error::NotFound(format!("validation execution {id}")))?;
        Ok(row.into())
    }
}

async fn find_by_id(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Result<Option<ExecutionRow>> {
    let row = sqlx::query_as(
        "SELECT id, repo_id, subject, agent_run_id, implementation_sha, manifest, manifest_sha256, idempotency_key, runner, status, stage, current_task_id, created_at, deadline_at          FROM validation_execution WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(row)
}

async fn find_by_key(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    repo_id: RepoId,
    subject: &str,
    idempotency_key: &str,
) -> Result<Option<ExecutionRow>> {
    sqlx::query_as(
        "SELECT id, repo_id, subject, agent_run_id, implementation_sha, manifest, manifest_sha256, idempotency_key, runner, status, stage, current_task_id, created_at, deadline_at \
         FROM validation_execution WHERE repo_id = $1 AND subject = $2 AND idempotency_key = $3",
    )
    .bind(repo_id.as_uuid())
    .bind(subject)
    .bind(idempotency_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)
}

async fn finish_existing(
    tx: sqlx::Transaction<'_, sqlx::Postgres>,
    existing: ExecutionRow,
    input: &NewValidationExecution,
    manifest_sha256: &str,
    strict_manifest: bool,
) -> Result<ValidationExecutionReservation> {
    // Rows stored before the canonical hash hold the hash of the manifest in its insertion order; their stored manifest is compared by
    // its canonical form, so the same manifest redelivered in another key order is not a conflict. Stored hashes are not rewritten.
    let same_manifest = existing.manifest_sha256 == manifest_sha256 || evidence::canonical_json_sha256(&existing.manifest) == manifest_sha256;
    // EE-1 task 1.3: a workload-deduplicated reservation (`strict_manifest`
    // false) binds to the same SHA by construction — the manifests of two
    // principals differ in their own check context, and that is not a
    // conflict, it is the shared physical execution.
    if existing.implementation_sha != input.implementation_sha || (strict_manifest && !same_manifest) {
        return Err(Error::Conflict("idempotency key is already bound to a different validation manifest".into()));
    }
    tx.commit().await.map_err(db_error)?;
    Ok(ValidationExecutionReservation { execution: existing.into(), created: false })
}

fn validate_input(input: &NewValidationExecution, max_active: i32) -> Result<()> {
    if input.subject.trim().is_empty() || input.subject.len() > 255 {
        return Err(Error::InvalidInput("validation execution subject must contain 1 to 255 bytes".into()));
    }
    if input.idempotency_key.trim().is_empty() || input.idempotency_key.len() > 200 {
        return Err(Error::InvalidInput("validation idempotency key must contain 1 to 200 bytes".into()));
    }
    if !matches!(input.runner.as_str(), "local" | "jenkins") {
        return Err(Error::InvalidInput("validation runner must be local or jenkins".into()));
    }
    if max_active < 1 {
        return Err(Error::InvalidInput("validation principal quota must be positive".into()));
    }
    let sha = &input.implementation_sha;
    if !(sha.len() == 40 || sha.len() == 64) || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::InvalidInput("validation implementation SHA must be 40 or 64 hexadecimal characters".into()));
    }
    if !input.manifest.is_object() {
        return Err(Error::InvalidInput("validation manifest must be a JSON object".into()));
    }
    Ok(())
}

/// What every way out of the running states writes in the transaction of its terminal update: the statement of the execution
/// (evidence-graph REQ-EVG-002) and the release of the principal's slot.
async fn record_terminal(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    subject: &str,
    repo_id: Uuid,
    implementation_sha: &str,
    manifest_sha256: &str,
    status: &str,
) -> Result<()> {
    // evidence-graph REQ-EVG-002: every way out of the running states ends here, so the statement is written once for each, in the
    // transaction of the terminal update. A call that finds the execution already terminal updates no row and writes nothing.
    let repo_id = RepoId::new(repo_id);
    let (repository_change_id, agent_task_id) = evidence::links_of_commit(&mut **tx, repo_id, implementation_sha).await?;
    evidence::record(
        &mut **tx,
        &evidence::NewEvidence {
            repo_id,
            subject_kind: evidence::SubjectKind::Commit,
            subject_ref: implementation_sha.to_string(),
            predicate_type: "validation.completed".to_string(),
            predicate: serde_json::json!({ "status": status, "manifest_sha256": manifest_sha256 }),
            produced_by_kind: evidence::ProducerKind::Execution,
            produced_by_id: id.to_string(),
            repository_change_id,
            agent_task_id,
        },
    )
    .await?;
    let released = sqlx::query(
        "UPDATE validation_execution_quota SET active_count = GREATEST(active_count - 1, 0), updated_at = now() WHERE principal_id = $1",
    )
    .bind(subject)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    if released.rows_affected() != 1 {
        return Err(Error::Other("validation execution quota row disappeared before terminal release".into()));
    }
    Ok(())
}

/// The hash a new execution stores: sha256 of the canonical JSON of the manifest, so it does not depend on the order of its keys.
fn manifest_sha256(manifest: &Value) -> Result<String> {
    Ok(evidence::canonical_json_sha256(manifest))
}

fn db_error(error: sqlx::Error) -> Error {
    Error::Other(format!("validation execution persistence failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    fn input(repo_id: RepoId, subject: String, key: &str, manifest: Value) -> NewValidationExecution {
        NewValidationExecution {
            id: Uuid::new_v4(),
            repo_id,
            subject,
            agent_run_id: None,
            implementation_sha: "a".repeat(40),
            manifest,
            idempotency_key: key.into(),
            runner: "local".into(),
            deadline_at: None,
        }
    }

    async fn repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("validation-execution-{repo_id}"))
            .bind(format!("/tmp/validation-execution-{repo_id}"))
            .execute(pool).await.unwrap();
        repo_id
    }

    #[test]
    fn validation_job_name_is_deterministic_for_an_execution() {
        let execution_id = Uuid::parse_str("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa").unwrap();
        assert_eq!(validation_job_name(execution_id), "agent-validate-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(validation_job_name(execution_id), validation_job_name(execution_id));
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL service"]
    async fn dispatcher_lease_rejects_progress_from_an_expired_owner() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let input = input(repo_id, format!("lease-{}", Uuid::new_v4()), "lease-expiry", json!({"tasks":[]})); 
        let execution = repository.reserve(input, 1).await.unwrap().execution;
        let first_lease = repository.claim(execution.id, 1).await.unwrap().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

        assert!(
            !repository.update_progress(execution.id, first_lease.lease_token, "running", "running", Some("test"), "", 30).await.unwrap(),
            "an expired lease owner must not extend or mutate the execution"
        );
        let second_lease = repository.claim(execution.id, 30).await.unwrap().unwrap();
        assert_ne!(first_lease.lease_token, second_lease.lease_token);
        assert!(repository.finish(execution.id, second_lease.lease_token, "succeeded", "done").await.unwrap());
    }

    /// What the evidence index holds about one implementation commit, oldest first: the body and the id of the producing execution.
    async fn validation_evidence(pool: &PgPool, repo_id: RepoId, sha: &str) -> Vec<(Value, String)> {
        sqlx::query_as("SELECT predicate, produced_by_id FROM evidence WHERE repo_id = $1 AND subject_ref = $2 AND predicate_type = 'validation.completed' ORDER BY produced_at, id")
            .bind(repo_id.as_uuid())
            .bind(sha)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    /// evidence-graph REQ-EVG-002: each way out of the running states, not only the successful one, leaves one statement; a repeated
    /// terminal call, one with a stale lease and a progress update leave none.
    #[tokio::test]
    async fn every_terminal_status_leaves_one_evidence_and_a_repeat_leaves_none() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        for (index, status) in ["succeeded", "failed", "cancelled", "timed_out"].into_iter().enumerate() {
            let sha = format!("{:040x}", index + 1);
            let mut new = input(repo_id, format!("evidence-{status}-{}", Uuid::new_v4()), "key", json!({"tasks":[{"id": status}]}));
            new.implementation_sha = sha.clone();
            let execution = repository.reserve(new, 1).await.unwrap().execution;
            let lease = repository.claim(execution.id, 30).await.unwrap().unwrap();
            assert!(repository.update_progress(execution.id, lease.lease_token, "running", "running", Some("check"), "", 30).await.unwrap());
            assert!(validation_evidence(&pool, repo_id, &sha).await.is_empty(), "{status}: a running execution says nothing yet");

            assert!(repository.finish(execution.id, lease.lease_token, status, "done").await.unwrap());
            assert_eq!(
                validation_evidence(&pool, repo_id, &sha).await,
                vec![(json!({ "status": status, "manifest_sha256": execution.manifest_sha256 }), execution.id.to_string())],
                "{status}: one statement, naming the execution that produced it"
            );
            assert!(!repository.finish(execution.id, lease.lease_token, status, "again").await.unwrap(), "{status}: a terminal execution is not finished twice");
            assert_eq!(validation_evidence(&pool, repo_id, &sha).await.len(), 1, "{status}: the repeated call wrote nothing");
        }
    }

    #[tokio::test]
    async fn a_terminal_call_with_an_expired_lease_leaves_no_evidence() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let mut new = input(repo_id, format!("evidence-expired-{}", Uuid::new_v4()), "key", json!({"tasks":[]}));
        new.implementation_sha = "e".repeat(40);
        let execution = repository.reserve(new, 1).await.unwrap().execution;
        let lease = repository.claim(execution.id, 1).await.unwrap().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        assert!(!repository.finish(execution.id, lease.lease_token, "succeeded", "late").await.unwrap());
        assert!(validation_evidence(&pool, repo_id, &"e".repeat(40)).await.is_empty());
    }

    /// The statement is written on the connection of the terminal update's transaction: on a pool of one connection a write made outside
    /// that transaction cannot get a connection and fails.
    #[tokio::test]
    async fn the_evidence_is_written_in_the_transaction_of_the_terminal_update() {
        let shared = test_support::ephemeral_db_pool().await;
        let single = sqlx::postgres::PgPoolOptions::new().max_connections(1).acquire_timeout(std::time::Duration::from_secs(3)).connect_with((*shared.connect_options()).clone()).await.unwrap();
        let repository = PostgresValidationExecutionRepository::new(single);
        let repo_id = repo(&shared).await;
        let mut new = input(repo_id, format!("evidence-tx-{}", Uuid::new_v4()), "key", json!({"tasks":[]}));
        new.implementation_sha = "d".repeat(40);
        let execution = repository.reserve(new, 1).await.unwrap().execution;
        let lease = repository.claim(execution.id, 30).await.unwrap().unwrap();
        assert!(repository.finish(execution.id, lease.lease_token, "failed", "boom").await.unwrap());
        assert_eq!(validation_evidence(&shared, repo_id, &"d".repeat(40)).await.len(), 1);
    }

    /// durable-validation-runtime 2.4 (cancel): a queued execution ends at once and frees the principal's slot; a running one is
    /// marked `cancelling` and stays so (the dispatcher's next progress update does not revive it); a finished one and one of
    /// another repository are not touched.
    #[tokio::test]
    async fn cancelling_ends_a_queued_execution_at_once_and_marks_a_running_one_for_its_dispatcher() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let other_repo_id = repo(&pool).await;
        let subject = format!("cancel-{}", Uuid::new_v4());

        let mut queued = input(repo_id, subject.clone(), "queued", json!({"tasks":[]}));
        queued.implementation_sha = "1".repeat(40);
        let queued = repository.reserve(queued, 1).await.unwrap().execution;
        assert!(repository.request_cancel(other_repo_id, queued.id).await.unwrap_err().to_string().contains("validation execution"), "another repository must see nothing");
        assert_eq!(repository.request_cancel(repo_id, queued.id).await.unwrap(), CancelOutcome::Cancelled);
        let view = repository.view_in_repo(repo_id, queued.id).await.unwrap();
        assert_eq!((view.summary.status.as_str(), view.summary.stage.as_str()), ("cancelled", "terminal"));
        assert!(view.summary.finished_at.is_some());
        assert_eq!(validation_evidence(&pool, repo_id, &"1".repeat(40)).await.len(), 1, "the end of an execution leaves its statement");
        assert!(repository.claim_next(30).await.unwrap().is_none_or(|lease| lease.id != queued.id), "a cancelled execution must not be dispatched");
        assert_eq!(repository.request_cancel(repo_id, queued.id).await.unwrap(), CancelOutcome::AlreadyFinished("cancelled".into()));
        // The slot is free again: the same principal can reserve another execution.
        let mut next = input(repo_id, subject.clone(), "next", json!({"tasks":[{"id":"next"}]}));
        next.implementation_sha = "2".repeat(40);
        repository.reserve(next, 1).await.expect("the cancelled execution must have released the quota");

        let mut running = input(repo_id, format!("cancel-running-{}", Uuid::new_v4()), "running", json!({"tasks":[{"id":"r"}]}));
        running.implementation_sha = "3".repeat(40);
        let running = repository.reserve(running, 1).await.unwrap().execution;
        let lease = repository.claim(running.id, 30).await.unwrap().unwrap();
        assert!(repository.update_progress(running.id, lease.lease_token, "running", "running", None, "", 30).await.unwrap());
        assert!(!repository.cancel_requested(running.id).await.unwrap());
        assert_eq!(repository.request_cancel(repo_id, running.id).await.unwrap(), CancelOutcome::Cancelling);
        assert!(repository.cancel_requested(running.id).await.unwrap());
        assert!(repository.update_progress(running.id, lease.lease_token, "running", "running", None, "", 30).await.unwrap());
        assert_eq!(repository.view_in_repo(repo_id, running.id).await.unwrap().summary.status, "cancelling", "a progress update must not revive a cancelled execution");
        assert_eq!(repository.request_cancel(repo_id, running.id).await.unwrap(), CancelOutcome::Cancelling, "asking twice is the same request");
        assert!(validation_evidence(&pool, repo_id, &"3".repeat(40)).await.is_empty(), "nothing is said until the Job is really gone");
        assert!(repository.finish(running.id, lease.lease_token, "cancelled", "stopped").await.unwrap());
        assert_eq!(repository.view_in_repo(repo_id, running.id).await.unwrap().summary.status, "cancelled");
    }

    #[test]
    fn manifest_hash_is_stable_and_sensitive_to_task_changes() {
        let first = json!({"tasks":[{"id":"check","command":["true"]}]});
        let reordered = json!({"tasks":[{"command":["true"],"id":"check"}]});
        let changed = json!({"tasks":[{"id":"check","command":["false"]}]});
        assert_eq!(manifest_sha256(&first).unwrap(), manifest_sha256(&reordered).unwrap());
        assert_ne!(manifest_sha256(&first).unwrap(), manifest_sha256(&changed).unwrap());
    }

    /// The hash this table held before the canonical form: sha256 of the manifest as serialized, in the order of its keys.
    fn legacy_manifest_sha256(manifest: &Value) -> String {
        Sha256::digest(serde_json::to_vec(manifest).unwrap()).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A key redelivered for an execution stored with the old (insertion-order) hash is the same request when the manifest is the same,
    /// in whatever order its keys arrive, and a conflict when the manifest differs. New rows store the canonical hash.
    #[tokio::test]
    async fn a_key_redelivered_for_an_execution_with_an_old_hash_finds_it_in_any_key_order() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let stored = json!({"tasks":[{"id":"check","command":["true"]}]});
        let reordered = json!({"tasks":[{"command":["true"],"id":"check"}]});
        let different = json!({"tasks":[{"id":"check","command":["false"]}]});
        let subject = format!("old-hash-{}", Uuid::new_v4());
        let first = repository.reserve(input(repo_id, subject.clone(), "key", stored.clone()), 5).await.unwrap().execution;
        assert_eq!(first.manifest_sha256, manifest_sha256(&reordered).unwrap(), "a new row stores the canonical hash, the same for every key order");
        sqlx::query("UPDATE validation_execution SET manifest_sha256 = $2 WHERE id = $1")
            .bind(first.id)
            .bind(legacy_manifest_sha256(&stored))
            .execute(&pool)
            .await
            .unwrap();

        for (label, manifest) in [("same order", &stored), ("another key order", &reordered)] {
            let again = repository.reserve(input(repo_id, subject.clone(), "key", manifest.clone()), 5).await.unwrap_or_else(|error| panic!("{label}: {error}"));
            assert!(!again.created && again.execution.id == first.id, "{label}: the redelivery finds the stored execution");
        }
        let refused = repository.reserve(input(repo_id, subject, "key", different), 5).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "a different manifest is still a conflict: {refused:?}");
    }

    #[test]
    fn validation_input_rejects_invalid_sha_quota_and_manifest() {
        let repo_id = RepoId::generate();
        let valid = input(repo_id, "subject".into(), "key", json!({"tasks":[]}));
        assert!(validate_input(&valid, 1).is_ok());
        assert!(validate_input(&valid, 0).is_err());
        let mut invalid_sha = valid.clone();
        invalid_sha.implementation_sha = "g".repeat(40);
        assert!(validate_input(&invalid_sha, 1).is_err());
        let mut invalid_manifest = valid;
        invalid_manifest.manifest = json!([]);
        assert!(validate_input(&invalid_manifest, 1).is_err());
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL service"]
    async fn concurrent_same_key_returns_one_execution_and_rejects_manifest_conflict() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = Arc::new(PostgresValidationExecutionRepository::new(pool.clone()));
        let repo_id = repo(&pool).await;
        let subject = format!("principal-{}", Uuid::new_v4());
        let first = input(repo_id, subject.clone(), "retry-key", json!({"tasks":[{"id":"check","command":["true"]}]}));
        let second = NewValidationExecution { id: Uuid::new_v4(), ..first.clone() };

        let (left, right) = tokio::join!(
            repository.reserve(first, 1),
            repository.reserve(second, 1)
        );
        let left = left.unwrap();
        let right = right.unwrap();
        assert_eq!(left.execution.id, right.execution.id);
        assert_ne!(left.created, right.created);

        let changed = input(repo_id, subject, "retry-key", json!({"tasks":[{"id":"check","command":["false"]}]}));
        assert!(matches!(repository.reserve(changed, 1).await, Err(Error::Conflict(_))));
        assert_eq!(repository.get(left.execution.id).await.unwrap().manifest_sha256, left.execution.manifest_sha256);
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL service"]
    async fn terminal_execution_releases_slot_and_reservation_repairs_stale_counter() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let subject = format!("quota-release-{}", Uuid::new_v4());
        let first = input(repo_id, subject.clone(), "first", json!({"sha":"first"}));
        let execution = repository.reserve(first, 1).await.unwrap().execution;
        let lease = repository.claim(execution.id, 30).await.unwrap().unwrap();

        assert!(repository.finish(execution.id, lease.lease_token, "succeeded", "done").await.unwrap());
        let active_count: i32 = sqlx::query_scalar(
            "SELECT active_count FROM validation_execution_quota WHERE principal_id = $1",
        )
        .bind(&subject)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(active_count, 0);

        // Simulate the leaked derived counter from earlier releases.
        sqlx::query("UPDATE validation_execution_quota SET active_count = 1 WHERE principal_id = $1")
            .bind(&subject)
            .execute(&pool)
            .await
            .unwrap();
        let second = input(repo_id, subject, "second", json!({"sha":"second"}));
        assert!(repository.reserve(second, 1).await.is_ok());
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL service"]
    async fn principal_quota_cas_limits_concurrent_distinct_executions() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = Arc::new(PostgresValidationExecutionRepository::new(pool.clone()));
        let first_repo = repo(&pool).await;
        let second_repo = repo(&pool).await;
        let subject = format!("quota-{}", Uuid::new_v4());
        let first = input(first_repo, subject.clone(), "first", json!({"sha":"a"}));
        let second = input(second_repo, subject.clone(), "second", json!({"sha":"b"}));

        let (left, right) = tokio::join!(
            repository.reserve(first, 1),
            repository.reserve(second, 1)
        );
        assert_ne!(left.is_ok(), right.is_ok());
        assert!(matches!(left, Err(Error::Conflict(_))) || matches!(right, Err(Error::Conflict(_))));
    }

    /// durable-validation-runtime REQ-VAL-002: a client that stopped waiting still reads the same execution, running and after its end.
    #[tokio::test]
    async fn a_running_execution_is_readable_by_id_and_keeps_its_logs_after_the_end() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let execution = repository.reserve(input(repo_id, format!("read-{}", Uuid::new_v4()), "read", json!({"tasks":[]})), 1).await.unwrap().execution;
        let lease = repository.claim(execution.id, 30).await.unwrap().unwrap();
        assert!(repository.update_progress(execution.id, lease.lease_token, "running", "running", Some("rust-workspace"), "", 30).await.unwrap());

        let running = repository.view_in_repo(repo_id, execution.id).await.unwrap();
        assert_eq!((running.summary.status.as_str(), running.summary.stage.as_str()), ("running", "running"));
        assert_eq!(running.summary.current_task_id.as_deref(), Some("rust-workspace"));
        assert!(running.summary.finished_at.is_none());

        assert!(repository.finish(execution.id, lease.lease_token, "failed", "compile error E0432").await.unwrap());
        let finished = repository.view_in_repo(repo_id, execution.id).await.unwrap();
        assert_eq!(finished.summary.status, "failed");
        assert_eq!(finished.logs, "compile error E0432");
        assert!(finished.summary.finished_at.is_some());
    }

    /// REQ-VAL-002: while a Job runs, each progress tick stores the log so far and the task running now, and a reader of the
    /// execution (the page, `get_validation_execution`) sees both; a later tick replaces them, and a `cancelling` mark survives it.
    #[tokio::test]
    async fn a_progress_update_makes_the_log_so_far_and_the_current_task_readable() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let execution = repository.reserve(input(repo_id, format!("live-{}", Uuid::new_v4()), "live", json!({"tasks":[]})), 1).await.unwrap().execution;
        let lease = repository.claim(execution.id, 30).await.unwrap().unwrap();

        let first = "TASK_RESULT id=a type=test status=started ts=1\ncompiling metadata\n";
        assert!(repository.update_progress(execution.id, lease.lease_token, "running", "running", Some("a"), first, 30).await.unwrap());
        let view = repository.view_in_repo(repo_id, execution.id).await.unwrap();
        assert_eq!(view.logs, first);
        assert_eq!(view.summary.current_task_id.as_deref(), Some("a"));
        assert!(view.summary.finished_at.is_none());

        let second = format!("{first}TASK_RESULT id=a type=test status=success ts=2\nTASK_RESULT id=b type=test status=started ts=3\n");
        assert!(repository.update_progress(execution.id, lease.lease_token, "running", "running", Some("b"), &second, 30).await.unwrap());
        let view = repository.view_in_repo(repo_id, execution.id).await.unwrap();
        assert_eq!(view.logs, second);
        assert_eq!(view.summary.current_task_id.as_deref(), Some("b"));

        // A cancel request arrives; the next tick still stores the newest log and keeps the mark.
        assert!(matches!(repository.request_cancel(repo_id, execution.id).await.unwrap(), CancelOutcome::Cancelling));
        let third = format!("{second}compiling agentgw\n");
        assert!(repository.update_progress(execution.id, lease.lease_token, "running", "running", Some("b"), &third, 30).await.unwrap());
        let view = repository.view_in_repo(repo_id, execution.id).await.unwrap();
        assert_eq!(view.summary.status, "cancelling");
        assert_eq!(view.logs, third);
    }

    /// REQ-VAL-004: a dispatcher that takes an execution over can tell whether the Job was ever created.
    #[tokio::test]
    async fn the_recorded_job_name_is_none_until_a_dispatcher_records_the_job() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let execution = repository.reserve(input(repo_id, format!("job-{}", Uuid::new_v4()), "job", json!({"tasks":[]})), 1).await.unwrap().execution;
        let lease = repository.claim(execution.id, 30).await.unwrap().unwrap();
        assert_eq!(repository.recorded_job_name(execution.id).await.unwrap(), None);
        assert!(repository.record_job_identity(execution.id, lease.lease_token, "agent-validate-x", Some("uid-1")).await.unwrap());
        assert_eq!(repository.recorded_job_name(execution.id).await.unwrap().as_deref(), Some("agent-validate-x"));
        assert!(matches!(repository.recorded_job_name(Uuid::new_v4()).await, Err(Error::NotFound(_))));
    }

    /// REQ-VAL-002: an execution of another repository is not found, so its id says nothing about it.
    #[tokio::test]
    async fn an_execution_of_another_repository_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let owner = repo(&pool).await;
        let other = repo(&pool).await;
        let execution = repository.reserve(input(owner, format!("foreign-{}", Uuid::new_v4()), "foreign", json!({"tasks":[]})), 1).await.unwrap().execution;

        assert!(matches!(repository.view_in_repo(other, execution.id).await, Err(Error::NotFound(_))));
        assert!(repository.list_in_repo(other, 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_executions_of_a_repository_are_listed_newest_first_within_the_limit() {
        let pool = test_support::ephemeral_db_pool().await;
        let repository = PostgresValidationExecutionRepository::new(pool.clone());
        let repo_id = repo(&pool).await;
        let subject = format!("list-{}", Uuid::new_v4());
        let mut ids = Vec::new();
        for key in ["one", "two", "three"] {
            let execution = repository.reserve(input(repo_id, subject.clone(), key, json!({"tasks":[key]})), 3).await.unwrap().execution;
            ids.push(execution.id);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        let listed = repository.list_in_repo(repo_id, 2).await.unwrap();
        assert_eq!(listed.iter().map(|row| row.id).collect::<Vec<_>>(), vec![ids[2], ids[1]]);
    }
}
