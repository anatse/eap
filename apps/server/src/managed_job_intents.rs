//! Durable controller-side intent for one managed Kubernetes Job attempt.
//!
//! The controller is deliberately not allowed to use a pod-local ledger as
//! the source of truth. This table is the platform-side compare-and-set
//! boundary shared by every controller replica and survives a controller
//! restart. Kubernetes remains the source of truth for the Job itself; this
//! resource records the platform intent and the run identity needed to
//! reconcile the two without creating a second Agent Run.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, RepoId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "managed Job intent API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), Action::Write)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[allow(clippy::result_large_err)]
async fn authorize_read(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), Action::Read)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Deserialize)]
pub struct ReserveIntentRequest {
    pub dedup_key: String,
    pub task_id: Uuid,
    pub profile_id: String,
    pub profile_version: u32,
    #[serde(default = "empty_explanation")]
    pub selection_explanation: serde_json::Value,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    /// REQ-ACI-020: the process definition a new chain walks, as the controller resolved it. Kept with
    /// the intent when its first attempt is reserved; a redelivered reservation keeps the original.
    #[serde(default)]
    pub process: Option<serde_json::Value>,
    /// REQ-ACI-028: the deployment the controller selected for this intent, so its lease can refuse a paused deployment.
    #[serde(default)]
    pub deployment_catalog_entity_id: Option<Uuid>,
}

fn empty_explanation() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Deserialize)]
pub struct UpdateIntentRequest {
    pub state: String,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
    pub lease_owner: Uuid,
    pub expected_state: String,
    #[serde(default)]
    pub expected_run_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct AcquireIntentLeaseRequest {
    pub lease_owner: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct DispatchEvaluationRequest {
    pub dedup_key: String,
    pub state: String,
    pub explanation: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ManagedJobIntentResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub task_id: Uuid,
    pub dedup_key: String,
    pub operation_key: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub attempt: i32,
    pub run_id: Option<Uuid>,
    pub state: String,
    pub last_error: Option<String>,
    pub selection_explanation: serde_json::Value,
    pub lease_owner: Option<Uuid>,
    /// When the current lease expires and this pending intent can be checked again.
    pub next_reconcile_at: Option<chrono::DateTime<chrono::Utc>>,
    /// When a deployment-token budget wait must be reconsidered. This is
    /// independent from the short controller lease and survives restarts.
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The process definition this chain is pinned to (REQ-ACI-020); `None` for a chain begun before pinning.
    pub process: Option<serde_json::Value>,
}

#[derive(Debug, sqlx::FromRow)]
struct IntentRow {
    id: Uuid,
    repo_id: Uuid,
    task_id: Uuid,
    dedup_key: String,
    operation_key: String,
    profile_id: String,
    profile_version: i32,
    attempt: i32,
    run_id: Option<Uuid>,
    state: String,
    last_error: Option<String>,
    selection_explanation: serde_json::Value,
    #[sqlx(default)]
    lease_owner: Option<Uuid>,
    #[sqlx(default)]
    lease_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    #[sqlx(default)]
    budget_retry_at: Option<chrono::DateTime<chrono::Utc>>,
    #[sqlx(default)]
    process: Option<serde_json::Value>,
}

impl From<IntentRow> for ManagedJobIntentResponse {
    fn from(row: IntentRow) -> Self {
        Self {
            id: row.id,
            repo_id: row.repo_id,
            task_id: row.task_id,
            dedup_key: row.dedup_key,
            operation_key: row.operation_key,
            profile_id: row.profile_id,
            profile_version: row.profile_version as u32,
            attempt: row.attempt,
            run_id: row.run_id,
            state: row.state,
            last_error: row.last_error,
            selection_explanation: row.selection_explanation,
            lease_owner: row.lease_owner,
            next_reconcile_at: row.lease_expires_at,
            retry_at: row.budget_retry_at,
            process: row.process,
        }
    }
}

/// The one question "may this intent be given a lease now?", for the sweep and for a direct lease alike (scheduled-task-start
/// 1.2, REQ-STS-001/003/004). New work (`pending`) is leased only when
///
/// * its start time has come (`start_not_before`, REQ-STS-001);
/// * the deployment of its model is not paused (REQ-ACI-028);
/// * its profile has a free slot: the slots held (leased `pending`, `run_created`, `job_created` with a live run, a retry attempt
///   that is due or whose run is live) plus its place
///   in the profile's queue stay within `max_concurrency` (REQ-STS-003). The queue order is the priority of the task, then the
///   start time (the time of queueing when there is none), then the creation; an intent that is not first is not leased, so a
///   direct lease cannot jump the queue.
///
/// Work already under way (`run_created`, a `job_created` whose run ended, `waiting_budget` that is due) keeps being leased
/// whatever the slot count: it owns its slot, and the slot gate is for work not yet started. Callers take the lease lock first
/// ([`LEASE_LOCK`]), so two of them never count the same free slot.
fn lease_sql(job_created_rule: &str, pick: &str) -> String {
    let abandoned = metadata::agent_run::run_abandoned_sql("run");
    format!(
        "WITH candidates AS (
            SELECT intent.id, intent.state, intent.profile_id, intent.profile_version, intent.max_concurrency, intent.updated_at,
                   CASE task.priority WHEN 'urgent' THEN 0 WHEN 'high' THEN 1 WHEN 'normal' THEN 2 ELSE 3 END AS urgency,
                   COALESCE(intent.start_not_before, intent.created_at) AS queued_since, intent.created_at
              FROM managed_job_intent intent
              JOIN agent_task task ON task.id = intent.task_id
             WHERE (task.execution_release IS NULL OR task.execution_release = 'released')
               AND (task.repository_change_id IS NULL OR EXISTS (SELECT 1 FROM repository_change rc WHERE rc.id = task.repository_change_id AND (rc.execution_release IS NULL OR rc.execution_release = 'released')))
               AND (intent.lease_expires_at IS NULL OR intent.lease_expires_at <= now())
               AND NOT EXISTS (SELECT 1 FROM managed_task_recovery recovery
                                WHERE recovery.task_id = task.id AND recovery.status <> 'confirmed')
               AND ((intent.state IN ('pending', 'run_created')
                    -- REQ-ACI-028: new work on a deployment whose provider limit is still shut is held, not leased, so the
                    -- task stays open and no run, claim or Job appears.
                    AND NOT EXISTS (SELECT 1 FROM model_deployment_pause pause
                                     WHERE pause.deployment_catalog_entity_id = intent.deployment_catalog_entity_id
                                       AND pause.paused_until > now() AND pause.lifted_at IS NULL))
                    OR (intent.state = 'waiting_budget' AND intent.budget_retry_at <= now())
                    OR {job_created_rule})
               -- REQ-STS-001: not before the task's start time.
               AND (intent.state <> 'pending' OR intent.start_not_before IS NULL OR intent.start_not_before <= now())
               -- REQ-STS-004: what holds a task back holds its intent back after its time has come and its slot is free: a task
               -- that is done, cancelled or blocked (SDEL REQ-SDEL-009: a legacy blocked row stays unexecutable), and an
               -- execution that is pausing, paused or cancelling (workbench D7).
               AND (intent.state NOT IN ('pending', 'waiting_budget') OR (
                        task.status NOT IN ('cancelled', 'done', 'blocked')
                        AND NOT EXISTS (SELECT 1 FROM product_process_execution execution
                                         WHERE execution.id = task.product_process_execution_id AND execution.status <> 'active')))
         ),
         ranked AS (
            SELECT candidate.*, row_number() OVER (
                       PARTITION BY candidate.profile_id, candidate.profile_version
                       ORDER BY candidate.urgency, candidate.queued_since, candidate.created_at, candidate.id) AS place
              FROM candidates candidate WHERE candidate.state = 'pending'
         ),
         held AS (
            SELECT holder.profile_id, holder.profile_version, count(*) AS holding FROM (
                SELECT slot.profile_id, slot.profile_version
                  FROM managed_job_intent slot LEFT JOIN agent_run run ON run.id = slot.run_id
                 WHERE (slot.state = 'pending' AND slot.lease_expires_at > now())
                    OR (slot.state = 'run_created' AND NOT {abandoned})
                    OR (slot.state = 'job_created' AND (run.status IN ('created', 'running') OR run.finished_at > now() - interval '30 seconds'))
                UNION ALL
                -- A retry attempt runs under its own run: the intent still names the first run, which has ended. Until the
                -- retry's run ends the chain keeps the slot (seen live in 4.1: three attempts ran at once on a one-slot profile).
                -- A retry that waits for a provider limit (`not_before` ahead) holds nothing: its deployment is paused anyway.
                -- A run that has just ended still holds its slot for 30 seconds: its chain may reserve the next attempt in that time, and
                -- the slot must not go to another task in the gap (seen live: the next task took it two seconds after the run ended).
                SELECT retry.profile_id, retry.profile_version
                  FROM managed_job_retry retry LEFT JOIN agent_run retry_run ON retry_run.id = retry.child_run_id
                 WHERE (retry.state IN ('reserved', 'run_created') AND (retry.not_before IS NULL OR retry.not_before <= now()))
                    OR (retry.state = 'job_created' AND (retry_run.status IN ('created', 'running') OR retry_run.finished_at > now() - interval '30 seconds'))
            ) holder
             GROUP BY holder.profile_id, holder.profile_version
         ),
         due AS (
            SELECT due_rows.id FROM (
                SELECT candidate.id, candidate.profile_id, candidate.updated_at AS since FROM candidates candidate WHERE candidate.state <> 'pending'
                UNION ALL
                SELECT ranked.id, ranked.profile_id, ranked.updated_at AS since
                  FROM ranked
                  LEFT JOIN held ON held.profile_id = ranked.profile_id AND held.profile_version = ranked.profile_version
                 WHERE ranked.max_concurrency IS NULL OR COALESCE(held.holding, 0) + ranked.place <= ranked.max_concurrency
            ) due_rows
            {pick}
         )
         UPDATE managed_job_intent intent
            SET lease_owner = $1, lease_expires_at = now() + interval '2 minutes'
           FROM due
          WHERE intent.id = due.id AND (intent.lease_expires_at IS NULL OR intent.lease_expires_at <= now())
         RETURNING intent.id, intent.repo_id, intent.task_id, intent.dedup_key,
                   intent.operation_key, intent.profile_id, intent.profile_version,
                   intent.attempt, intent.run_id, intent.state, intent.last_error,
                   intent.selection_explanation, intent.lease_owner, intent.lease_expires_at,
                   intent.budget_retry_at, intent.process"
    )
}

/// Every lease is given under this transaction lock, so that two sweeps or a sweep and a direct lease count the free slots of a
/// profile one after the other, never at the same time.
const LEASE_LOCK: &str = "SELECT pg_advisory_xact_lock(hashtext('managed-job-intent-lease'))";

async fn list_due_intents(pool: &sqlx::PgPool, lease_owner: Uuid) -> Result<Vec<IntentRow>, sqlx::Error> {
    let sql = lease_sql(
        "(intent.state = 'job_created' AND EXISTS (
                        SELECT 1 FROM agent_run
                         WHERE agent_run.id = intent.run_id
                           AND agent_run.status IN ('created', 'running', 'completed', 'failed', 'cancelled', 'timed_out')))",
        "ORDER BY due_rows.since, due_rows.id LIMIT 100",
    );
    let mut transaction = pool.begin().await?;
    sqlx::query(LEASE_LOCK).execute(&mut *transaction).await?;
    let rows = sqlx::query_as::<_, IntentRow>(sqlx::AssertSqlSafe(sql)).bind(lease_owner).fetch_all(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(rows)
}

/// The sweep restricted to the given intents. Only the *pick* is restricted: the candidates, the queue places and the slots are
/// computed as for the whole sweep, so the answer for those intents is the one the real sweep gives. For tests, which share one
/// database: a test of the queue must not lease the intents of the others.
#[cfg(test)]
async fn list_due_among(pool: &sqlx::PgPool, lease_owner: Uuid, intent_ids: &[Uuid]) -> Result<Vec<IntentRow>, sqlx::Error> {
    let sql = lease_sql(
        "(intent.state = 'job_created' AND EXISTS (
                        SELECT 1 FROM agent_run
                         WHERE agent_run.id = intent.run_id
                           AND agent_run.status IN ('created', 'running', 'completed', 'failed', 'cancelled', 'timed_out')))",
        "WHERE due_rows.id = ANY($2) ORDER BY due_rows.since, due_rows.id LIMIT 100",
    );
    let mut transaction = pool.begin().await?;
    sqlx::query(LEASE_LOCK).execute(&mut *transaction).await?;
    let rows = sqlx::query_as::<_, IntentRow>(sqlx::AssertSqlSafe(sql)).bind(lease_owner).bind(intent_ids).fetch_all(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(rows)
}

/// A direct lease of one intent, by the same rule as the sweep. `None` when the rule does not give it now.
async fn lease_one_intent(pool: &sqlx::PgPool, intent_id: Uuid, repo_id: RepoId, lease_owner: Uuid) -> Result<Option<IntentRow>, sqlx::Error> {
    // A direct lease also takes a `job_created` intent whatever its run: the controller that created the Job asks for it.
    let sql = lease_sql("intent.state = 'job_created'", "WHERE due_rows.id = $2 AND EXISTS (SELECT 1 FROM managed_job_intent owner WHERE owner.id = $2 AND owner.repo_id = $3)");
    let mut transaction = pool.begin().await?;
    sqlx::query(LEASE_LOCK).execute(&mut *transaction).await?;
    let row = sqlx::query_as::<_, IntentRow>(sqlx::AssertSqlSafe(sql)).bind(lease_owner).bind(intent_id).bind(repo_id.as_uuid()).fetch_optional(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(row)
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
/// The next attempt number of a task that no generation of it has ever used -- the fence a
/// reservation's operation key is built from. The fence is per task, not per row: a returned
/// intent row keeps its attempt in history, and a finished chain leaves its retries there, so a
/// new attempt must clear both before it can claim a key. One number above every attempt in
/// either table is a key no completed Kubernetes Job of this task carries anymore.
async fn next_task_attempt(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    repo_id: RepoId,
    task_id: Uuid,
) -> Result<i32, Error> {
    sqlx::query_scalar(
        "SELECT GREATEST(
                    COALESCE((SELECT MAX(attempt) FROM managed_job_intent WHERE repo_id = $1 AND task_id = $2), 0),
                    COALESCE((SELECT MAX(attempt) FROM managed_job_retry WHERE repo_id = $1 AND task_id = $2), 0)
                ) + 1",
    )
    .bind(repo_id.as_uuid())
    .bind(task_id)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|error| Error::Other(error.to_string()))
}

#[allow(clippy::indexing_slicing)]
pub async fn reserve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_uuid): Path<Uuid>,
    Json(request): Json<ReserveIntentRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if request.dedup_key.trim().is_empty()
        || request.profile_id.trim().is_empty()
        || request.profile_version == 0
    {
        return error_response(Error::InvalidInput(
            "dedup_key, profile_id and positive profile_version are required".into(),
        ));
    }
    let selection_explanation = if request.selection_explanation.as_object().is_some_and(|value| value.is_empty()) {
        // Rolling-upgrade compatibility for a controller replica that predates
        // the explanation field; the reserved identity still remains explicit.
        serde_json::json!({
            "selected": { "profile_id": request.profile_id, "profile_version": request.profile_version },
            "excluded_candidates": [],
            "unmatched_optional_hints": [],
        })
    } else {
        request.selection_explanation.clone()
    };
    if !selection_explanation.is_object() || selection_explanation.to_string().len() > 16_384
    {
        return error_response(Error::InvalidInput(
            "selection_explanation must be an object no larger than 16 KiB".into(),
        ));
    }
    let selected = &selection_explanation["selected"];
    if selected["profile_id"].as_str() != Some(request.profile_id.trim())
        || selected["profile_version"].as_u64() != Some(u64::from(request.profile_version))
    {
        return error_response(Error::InvalidInput(
            "selection_explanation must identify the reserved profile and version".into(),
        ));
    }
    if let Some(process) = &request.process
        && !(process.is_object() && process.to_string().len() <= 16_384)
    {
        return error_response(Error::InvalidInput("process must be an object no larger than 16 KiB".into()));
    }
    let task_repo: Option<Uuid> = match sqlx::query_scalar(
        "SELECT repo_id FROM agent_task WHERE id = $1",
    )
    .bind(request.task_id)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(value) => value,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if task_repo != Some(repo_id.as_uuid()) {
        return error_response(Error::InvalidInput(
            "task_id does not belong to repository".into(),
        ));
    }

    let mut transaction = match state.db_pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let linked_execution: Option<(Option<Uuid>, bool)> = match sqlx::query_as(
        "SELECT task.product_process_execution_id,
                EXISTS (SELECT 1 FROM managed_task_recovery recovery WHERE recovery.task_id = task.id AND recovery.status <> 'confirmed')
           FROM agent_task task WHERE task.id = $1 AND task.repo_id = $2 FOR SHARE",
    ).bind(request.task_id).bind(repo_id.as_uuid()).fetch_optional(&mut *transaction).await {
        Ok(execution) => execution,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if linked_execution.as_ref().is_some_and(|(_, recovery_active)| *recovery_active) {
        return error_response(Error::Conflict("managed task recovery is stopping the current operation".into()));
    }
    let execution_status: Option<String> = if let Some((Some(execution_id), _)) = linked_execution {
        match sqlx::query_scalar("SELECT status FROM product_process_execution WHERE id = $1 FOR SHARE")
            .bind(execution_id).fetch_optional(&mut *transaction).await {
                Ok(status) => status,
                Err(error) => return error_response(Error::Other(error.to_string())),
            }
    } else { None };
    if execution_status.as_deref().is_some_and(|status| status != "active") {
        return error_response(Error::Conflict("product-process execution is pausing or paused; new managed dispatch is held".into()));
    }
    // A profile at its limit no longer refuses the reservation (scheduled-task-start 1.2, REQ-STS-003): the intent is
    // recorded with the limit and waits in the profile's queue; the lease is what a free slot gives. A limit of zero is still
    // a mistake of the caller.
    if request.max_concurrency == Some(0) {
        return error_response(Error::InvalidInput("max_concurrency must be positive".into()));
    }
    // Insert first so concurrent reservations do not both observe an empty
    // table and race into a unique-constraint error. `ON CONFLICT DO NOTHING`
    // waits for the competing transaction, then the loser reads the committed
    // row under the same transaction lock below. No conflict target on purpose: the row
    // has a second unique key (`operation_key`, derived from the task's attempt fence
    // here), and two replicas of the controller that reserve one task at the same
    // instant violate either one; a target on one index answers the other with an
    // error (seen live, HTTP 500). Both replicas derive the same next attempt from
    // the fence, so the loser's insert conflicts on that derived key and falls through
    // to the committed row below -- the same convergence as before.
    // The operation key is per attempt, not per task: the first attempt of a task
    // keeps the historical base key, every later attempt appends `:attempt-{N}` from
    // the task's fence. A returned task's new reservation must never take a key an
    // older generation spent: the completed Kubernetes Job of that generation keeps
    // its key in the cluster, and the controller's lookup by the reused key finds
    // it, records `job_confirmed` and creates nothing (seen live: a reopened task's
    // run stayed `created` with `started_at` null). The fence clears everything the
    // task ever ran -- its returned intent rows AND its finished chain's retries --
    // because the chain's retry Jobs keep their own `:attempt-{N}` keys too.
    let inserted = match sqlx::query_as::<_, IntentRow>(
        "WITH next_attempt AS (
             SELECT GREATEST(
                        COALESCE((SELECT MAX(attempt) FROM managed_job_intent WHERE repo_id = $1 AND task_id = $2), 0),
                        COALESCE((SELECT MAX(attempt) FROM managed_job_retry WHERE repo_id = $1 AND task_id = $2), 0)
                    ) + 1 AS attempt
         )
         INSERT INTO managed_job_intent
             (repo_id, task_id, dedup_key, operation_key, attempt, profile_id, profile_version, selection_explanation, process, deployment_catalog_entity_id,
              start_not_before, max_concurrency)
         SELECT $1, $2, $3,
                CASE WHEN next_attempt.attempt = 1 THEN $3 ELSE $3 || ':attempt-' || next_attempt.attempt END,
                next_attempt.attempt, $4, $5, $6, $7, $8,
                (SELECT start_not_before FROM agent_task WHERE id = $2), $9
           FROM next_attempt
         ON CONFLICT DO NOTHING
         RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                   profile_version, attempt, run_id, state, last_error, selection_explanation, process",
    )
    .bind(repo_id.as_uuid())
    .bind(request.task_id)
    .bind(request.dedup_key.trim())
    .bind(request.profile_id.trim())
    .bind(request.profile_version as i32)
    .bind(&selection_explanation)
    .bind(&request.process)
    .bind(request.deployment_catalog_entity_id)
    .bind(request.max_concurrency.and_then(|limit| i32::try_from(limit).ok()))
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(row) => row,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let existing = match inserted {
        Some(row) => Some(row),
        None => match sqlx::query_as::<_, IntentRow>(
            "SELECT id, repo_id, task_id, dedup_key, operation_key, profile_id,
                    profile_version, attempt, run_id, state, last_error, selection_explanation, process
               FROM managed_job_intent
              WHERE repo_id = $1 AND dedup_key = $2
              FOR UPDATE",
        )
        .bind(repo_id.as_uuid())
        .bind(request.dedup_key.trim())
        .fetch_optional(&mut *transaction)
        .await
        {
            Ok(row) => row,
            Err(error) => return error_response(Error::Other(error.to_string())),
        },
    };

    let row = if let Some(row) = existing {
        let task_status: String = match sqlx::query_scalar(
            "SELECT status FROM agent_task WHERE id = $1 AND repo_id = $2",
        )
        .bind(row.task_id)
        .bind(repo_id.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        {
            Ok(status) => status,
            Err(error) => return error_response(Error::Other(error.to_string())),
        };
        let run_status: Option<String> = match row.run_id {
            Some(run_id) => match sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(status) => status,
                Err(error) => return error_response(Error::Other(error.to_string())),
            },
            None => None,
        };
        let old_run_is_terminal = run_status.as_deref().is_some_and(|status| {
            matches!(status, "completed" | "failed" | "cancelled" | "timed_out")
        });
        if task_status == "open" && (old_run_is_terminal || row.state == "blocked") {
            // The task's attempt fence, not `row.attempt + 1`: the chain of this very row may
            // have spent `:attempt-2..N` keys on its retries, and handing the task the key of
            // one of its own completed retry Jobs is the same false `job_confirmed` the
            // returned-row path above guards against.
            let attempt = match next_task_attempt(&mut transaction, repo_id, row.task_id).await {
                Ok(attempt) => attempt,
                Err(error) => return error_response(error),
            };
            let operation_key = format!("{}:attempt-{attempt}", row.dedup_key);
            match sqlx::query_as::<_, IntentRow>(
                "UPDATE managed_job_intent
                    SET operation_key = $2, profile_id = $3, profile_version = $4,
                        attempt = $5, run_id = NULL, state = 'pending',
                        last_error = NULL, selection_explanation = $6, process = $7, updated_at = now(),
                        start_not_before = (SELECT start_not_before FROM agent_task WHERE id = managed_job_intent.task_id),
                        max_concurrency = $8
                  WHERE id = $1
              RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                        profile_version, attempt, run_id, state, last_error, selection_explanation, process",
            )
            .bind(row.id)
            .bind(operation_key)
            .bind(request.profile_id.trim())
            .bind(request.profile_version as i32)
            .bind(attempt)
            .bind(&selection_explanation)
            .bind(&request.process)
            .bind(request.max_concurrency.and_then(|limit| i32::try_from(limit).ok()))
            .fetch_one(&mut *transaction)
            .await
            {
                Ok(row) => row,
                Err(error) => return error_response(Error::Other(error.to_string())),
            }
        } else if task_status == "open"
            && row.run_id.is_none()
            && row.state == "pending"
            && (row.profile_id != request.profile_id.trim() || row.profile_version != request.profile_version as i32)
        {
            // The intent was reserved for a profile that dispatch no longer selects (the catalog changed between the
            // two selections) and nothing has started on it: no run, no Job. Any lease is cleared: the intent sweep re-leases a pending intent every
            // two minutes, so a lease says nothing about work in progress, and the holder's own update needs its lease, so it
            // cannot start a run on the old profile. Keep the intent and its
            // operation key, move it to the profile of the current selection. Without this the controller finds the
            // old profile on the intent, reports `profile_mismatch` (not retryable) and the task never starts.
            match sqlx::query_as::<_, IntentRow>(
                "UPDATE managed_job_intent
                    SET profile_id = $2, profile_version = $3, selection_explanation = $4, process = $5,
                        deployment_catalog_entity_id = $6, max_concurrency = $7, last_error = NULL,
                        lease_owner = NULL, lease_expires_at = NULL, updated_at = now()
                  WHERE id = $1 AND run_id IS NULL AND state = 'pending'
              RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                        profile_version, attempt, run_id, state, last_error, selection_explanation, process",
            )
            .bind(row.id)
            .bind(request.profile_id.trim())
            .bind(request.profile_version as i32)
            .bind(&selection_explanation)
            .bind(&request.process)
            .bind(request.deployment_catalog_entity_id)
            .bind(request.max_concurrency.and_then(|limit| i32::try_from(limit).ok()))
            .fetch_optional(&mut *transaction)
            .await
            {
                Ok(Some(moved)) => moved,
                Ok(None) => row,
                Err(error) => return error_response(Error::Other(error.to_string())),
            }
        } else {
            row
        }
    } else {
        return error_response(Error::Other("managed Job intent insert returned no row".into()))
    };
    if let Err(error) = transaction.commit().await {
        return error_response(Error::Other(error.to_string()));
    }
    Json(ManagedJobIntentResponse::from(row)).into_response()
}

pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, intent_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<UpdateIntentRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if !matches!(request.state.as_str(), "pending" | "waiting_budget" | "run_created" | "job_created" | "blocked") {
        return error_response(Error::InvalidInput("invalid managed Job intent state".into()));
    }
    if request.state == "waiting_budget" && request.retry_at.is_none() {
        return error_response(Error::InvalidInput("waiting_budget requires retry_at".into()));
    }
    if let Some(run_id) = request.run_id {
        let run_repo: Option<Uuid> =
            match sqlx::query_scalar("SELECT repo_id FROM agent_run WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&state.db_pool)
                .await
            {
                Ok(repo) => repo,
                Err(error) => return error_response(Error::Other(error.to_string())),
            };
        if run_repo != Some(repo_id.as_uuid()) {
            return error_response(Error::InvalidInput("run_id does not belong to repository".into()));
        }
    }
    let row = match sqlx::query_as::<_, IntentRow>(
        "WITH ownership AS (
            SELECT EXISTS (
                SELECT 1
                  FROM managed_job_intent intent
                  JOIN agent_task task ON task.id = intent.task_id
                  JOIN repository repo ON repo.id = task.repo_id
                  JOIN catalog_entity deployment ON deployment.id = intent.deployment_catalog_entity_id
                 WHERE intent.id = $1 AND intent.repo_id = $2 AND intent.run_id IS NULL
                   AND repo.org_id IS DISTINCT FROM deployment.org_id
            ) AS deployment_outside_repository_organization
         )
         UPDATE managed_job_intent
            SET state = CASE WHEN ownership.deployment_outside_repository_organization AND $3 = 'pending' AND $4 IS NULL THEN 'blocked' ELSE $3 END,
                run_id = COALESCE($4, run_id),
                last_error = CASE WHEN ownership.deployment_outside_repository_organization AND $3 = 'pending' AND $4 IS NULL
                    THEN 'selected model deployment belongs to a different organization than the task repository' ELSE $5 END,
                budget_retry_at = CASE WHEN $3 = 'waiting_budget' THEN $6 ELSE NULL END,
                lease_owner = CASE WHEN ownership.deployment_outside_repository_organization AND $3 = 'pending' AND $4 IS NULL THEN NULL WHEN $3 IN ('waiting_budget', 'job_created', 'blocked') THEN NULL ELSE lease_owner END,
                lease_expires_at = CASE WHEN ownership.deployment_outside_repository_organization AND $3 = 'pending' AND $4 IS NULL THEN NULL WHEN $3 IN ('waiting_budget', 'job_created', 'blocked') THEN NULL ELSE now() + interval '2 minutes' END,
                updated_at = now()
         FROM ownership
          WHERE id = $1 AND repo_id = $2
            AND lease_owner = $7 AND lease_expires_at > now()
            AND state = $8 AND run_id IS NOT DISTINCT FROM $9
            AND ($3 NOT IN ('run_created', 'job_created') OR NOT EXISTS (
                SELECT 1
                  FROM agent_task task
                  JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
                 WHERE task.id = managed_job_intent.task_id
                   AND execution.status <> 'active'
            ))
      RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                        profile_version, attempt, run_id, state, last_error, selection_explanation, lease_owner, lease_expires_at, budget_retry_at, process",
    )
    .bind(intent_id)
    .bind(repo_id.as_uuid())
    .bind(request.state)
    .bind(request.run_id)
    .bind(request.last_error)
    .bind(request.retry_at)
    .bind(request.lease_owner)
    .bind(request.expected_state)
    .bind(request.expected_run_id)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error_response(Error::Conflict("managed Job intent lease or expected state is stale".into())),
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    Json(ManagedJobIntentResponse::from(row)).into_response()
}

pub async fn acquire_lease(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, intent_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<AcquireIntentLeaseRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let row = match lease_one_intent(&state.db_pool, intent_id, repo_id, request.lease_owner).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            type RefusedIntent = (String, Option<chrono::DateTime<chrono::Utc>>, bool, Option<chrono::DateTime<chrono::Utc>>);
            let known: Option<RefusedIntent> = sqlx::query_as(
                "SELECT intent.state, intent.start_not_before,
                        EXISTS (SELECT 1 FROM model_deployment_pause pause
                                 WHERE pause.deployment_catalog_entity_id = intent.deployment_catalog_entity_id
                                   AND pause.paused_until > now() AND pause.lifted_at IS NULL),
                        intent.lease_expires_at
                   FROM managed_job_intent intent WHERE intent.id = $1 AND intent.repo_id = $2",
            ).bind(intent_id).bind(repo_id.as_uuid()).fetch_optional(&state.db_pool).await.unwrap_or(None);
            let Some((state_name, start, paused, lease_expires_at)) = known else {
                return error_response(Error::NotFound("managed Job intent not found".into()));
            };
            let leased = lease_expires_at.is_some_and(|at| at > chrono::Utc::now());
            return if state_name == "pending" && !leased && start.is_some_and(|at| at > chrono::Utc::now()) {
                error_response(Error::Conflict(format!("the task of this intent may not start before {} UTC", start.map_or_else(String::new, |at| at.format("%Y-%m-%d %H:%M").to_string()))))
            } else if paused {
                error_response(Error::Conflict("the model deployment of this intent is paused until its provider's limit resets".into()))
            } else if state_name == "pending" && !leased {
                error_response(Error::Conflict("this intent waits in its profile's queue: no free slot, or an earlier intent comes first".into()))
            } else {
                error_response(Error::Conflict("managed Job intent is already leased or no longer claimable".into()))
            };
        }
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    Json(ManagedJobIntentResponse::from(row)).into_response()
}

/// An open task nobody is dispatching: no intent was ever reserved for it, and it asks for a managed agent by tag (the rule
/// of `requests_managed_agent` in the controller core; the query repeats it so that untagged tasks do not fill the limited
/// offer). `coding_ready` is the flag the `task-status-changed` event carries.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct UndispatchedTask {
    pub task_id: Uuid,
    pub repo_id: Uuid,
    pub skill_tags: Vec<String>,
    pub coding_ready: bool,
}

/// How long an open task is left to its own event before the sweep offers it: the event is then still on its way, and
/// the sweep must not race it.
const UNDISPATCHED_GRACE_SECONDS: i64 = 30;

/// REQ-STS-003: the event that opens a task is the only trigger the controller has, and it is lost when no profile
/// can take the task at that moment. An open task without any intent is such a task, once its start time (if any) has come:
/// before that the controller would select a profile for it again and again to no end. A task with an intent in any state
/// (also `blocked`) is not offered: a blocked dispatch is ended on purpose and must not come back every tick.
async fn undispatched_tasks(pool: &sqlx::PgPool, grace_seconds: i64, repo_ids: &[Uuid]) -> Result<Vec<UndispatchedTask>, sqlx::Error> {
    sqlx::query_as::<_, UndispatchedTask>(
        "SELECT task.id AS task_id, task.repo_id, task.skill_tags,
                (task.spec_change_task_id IS NOT NULL OR task.merge_request_id IS NOT NULL
                 OR EXISTS (SELECT 1 FROM ai_review_follow_up follow_up WHERE follow_up.fix_task_id = task.id)) AS coding_ready
           FROM agent_task task
          WHERE task.status = 'open'
            AND (task.execution_release IS NULL OR task.execution_release = 'released')
            AND (task.repository_change_id IS NULL OR EXISTS (SELECT 1 FROM repository_change rc WHERE rc.id = task.repository_change_id AND (rc.execution_release IS NULL OR rc.execution_release = 'released')))
            AND task.repo_id = ANY($2)
            AND task.updated_at < now() - make_interval(secs => $1)
            AND EXISTS (SELECT 1 FROM unnest(task.skill_tags) AS tag
                         WHERE lower(btrim(tag)) IN ('coding', 'explore', 'propose')
                            OR (lower(btrim(tag)) LIKE 'agent:%' AND length(btrim(tag)) > 6)
                            OR btrim(tag) LIKE 'product-process-profile:%')
            AND (task.start_not_before IS NULL OR task.start_not_before <= now())
            AND NOT EXISTS (SELECT 1 FROM managed_job_intent intent WHERE intent.task_id = task.id)
          ORDER BY task.created_at, task.id
          LIMIT 100",
    )
    .bind(grace_seconds as f64)
    .bind(repo_ids)
    .fetch_all(pool)
    .await
}

/// The repositories that have an open task nobody is dispatching, before any limit: the caller's access is decided per
/// repository, and a task of a repository it cannot write must not crowd the offer out.
async fn undispatched_repos(pool: &sqlx::PgPool, grace_seconds: i64) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT task.repo_id FROM agent_task task
          WHERE task.status = 'open'
            AND (task.execution_release IS NULL OR task.execution_release = 'released')
            AND (task.repository_change_id IS NULL OR EXISTS (SELECT 1 FROM repository_change rc WHERE rc.id = task.repository_change_id AND (rc.execution_release IS NULL OR rc.execution_release = 'released')))
            AND task.updated_at < now() - make_interval(secs => $1)
            AND EXISTS (SELECT 1 FROM unnest(task.skill_tags) AS tag
                         WHERE lower(btrim(tag)) IN ('coding', 'explore', 'propose')
                            OR (lower(btrim(tag)) LIKE 'agent:%' AND length(btrim(tag)) > 6)
                            OR btrim(tag) LIKE 'product-process-profile:%')
            AND (task.start_not_before IS NULL OR task.start_not_before <= now())
            AND NOT EXISTS (SELECT 1 FROM managed_job_intent intent WHERE intent.task_id = task.id)",
    )
    .bind(grace_seconds as f64)
    .fetch_all(pool)
    .await
}

/// REQ-STS-003: the open tasks the caller may dispatch. The controller writes the dispatch evaluation and reserves the intent
/// of each task it is offered, which needs `write` on the task's repository; a task of a repository it cannot write was offered
/// on every tick and refused with 403 every time (seen live, a few tasks of other repositories, every five seconds).
async fn offered_tasks(state: &AppState, claims: &auth::Claims, grace_seconds: i64) -> Result<Vec<UndispatchedTask>, sqlx::Error> {
    let mut writable = Vec::new();
    for repo_id in undispatched_repos(&state.db_pool, grace_seconds).await? {
        if state.authorizer.enforce(claims, Resource::Repository(RepoId::new(repo_id)), Action::Write).await.is_ok() {
            writable.push(repo_id);
        }
    }
    undispatched_tasks(&state.db_pool, grace_seconds, &writable).await
}

pub async fn list_undispatched(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = crate::pslc_work_items::enqueue_attempts(&state, &claims).await {
        return error_response(error);
    }
    match offered_tasks(&state, &claims, UNDISPATCHED_GRACE_SECONDS).await {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}

pub async fn list_due(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match list_due_intents(&state.db_pool, Uuid::new_v4()).await {
        Ok(rows) => Json(
            rows.into_iter()
                .map(ManagedJobIntentResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}


#[derive(Debug, Deserialize)]
pub struct RetryEscalationProfile {
    pub profile_id: String,
    pub profile_version: u32,
    pub max_attempts: u32,
}

#[derive(Debug, Deserialize)]
pub struct ReserveManagedRetryRequest {
    pub expected_run_id: Uuid,
    pub max_attempts: u32,
    #[serde(default)]
    pub escalation_depth: u32,
    #[serde(default)]
    pub escalation_profile: Option<RetryEscalationProfile>,
    /// Seconds a retry waits after `provider_unavailable` when the failure names no `Retry-After` (the profile's
    /// `provider_retry_delay_seconds`); absent: [`DEFAULT_PROVIDER_RETRY_DELAY_SECONDS`].
    #[serde(default)]
    pub provider_retry_delay_seconds: Option<u32>,
    /// The profile's `max_model_limit_wait_seconds`: the whole time the chain may wait on model limits (REQ-ACI-025).
    /// Absent: [`DEFAULT_MODEL_LIMIT_WAIT_SECONDS`].
    #[serde(default)]
    pub max_model_limit_wait_seconds: Option<u32>,
    /// The root pinned profile's active-time budget for the entire retry chain.
    #[serde(default)]
    pub max_active_time_seconds: Option<u64>,
}

/// How long a retry waits after a provider failure that did not say how long to wait.
pub const DEFAULT_PROVIDER_RETRY_DELAY_SECONDS: u32 = 300;
/// The whole time a chain may wait on model limits, when the profile names none: 48 hours (REQ-ACI-025).
pub const DEFAULT_MODEL_LIMIT_WAIT_SECONDS: u32 = 172_800;
/// The longest a profile may allow: 7 days. A larger value is a configuration error, not a longer wait.
pub const MAX_MODEL_LIMIT_WAIT_SECONDS: u32 = 604_800;

#[derive(Debug, Deserialize)]
pub struct UpdateManagedRetryRequest {
    pub state: String,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Apply the update only if the retry is still in this state. A controller replica that lost the race to
    /// create a retry's run reports from the state it saw; if the winner has moved the retry on, the loser's
    /// report changes nothing. Absent: unconditional, as before.
    #[serde(default)]
    pub expected_state: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ManagedJobRetryResponse {
    pub id: Uuid,
    pub intent_id: Uuid,
    pub repo_id: Uuid,
    pub task_id: Uuid,
    pub attempt: i32,
    pub parent_run_id: Uuid,
    pub child_run_id: Uuid,
    pub operation_key: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub profile_attempt: i32,
    pub escalation_level: i32,
    pub root_profile_id: String,
    pub root_profile_version: u32,
    pub state: String,
    pub last_error: Option<String>,
    pub active_time_remaining_seconds: Option<u64>,
    /// The process definition the chain is pinned to (REQ-ACI-020): the intent's, so every retry of the
    /// chain walks the one the first attempt did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
pub struct ReserveManagedRetryResponse {
    /// `retry_reserved`, `exhausted`, `not_retryable`, or `needs_decomposition`: the chain stopped
    /// because the task is too large for one attempt and its task is blocked (REQ-ACI-017).
    pub decision: String,
    pub retry: Option<ManagedJobRetryResponse>,
    /// The task this call blocked for decomposition, so the caller can announce the transition.
    #[serde(skip)]
    pub blocked_task: Option<Uuid>,
}

/// The request to split the task that the platform writes into the run that stopped the chain on
/// two refused plans in a row on its last profile (ACI27): what happened and the trace.
fn decomposition_request(previous_run: Uuid, run: Uuid, last_error: Option<&str>) -> String {
    let mut text = format!(
        "Задача возвращена в проектирование: две попытки подряд на последнем профиле цепочки не смогли составить план, \
         который проходит проверку по найденной области (предыдущая попытка {previous_run}, эта попытка {run}). \
         Разбейте задачу или уточните её текст и верните её в очередь."
    );
    if let Some(error) = last_error.filter(|error| !error.trim().is_empty()) {
        text.push_str(" Последняя ошибка: ");
        text.extend(error.chars().take(2_000));
    }
    text
}

#[derive(Debug, sqlx::FromRow)]
struct RetryRow {
    id: Uuid,
    intent_id: Uuid,
    repo_id: Uuid,
    task_id: Uuid,
    attempt: i32,
    parent_run_id: Uuid,
    child_run_id: Uuid,
    operation_key: String,
    profile_id: String,
    profile_version: i32,
    profile_attempt: i32,
    escalation_level: i32,
    root_profile_id: String,
    root_profile_version: i32,
    state: String,
    last_error: Option<String>,
    #[sqlx(default)]
    active_time_remaining_seconds: Option<i64>,
    #[sqlx(default)]
    process: Option<serde_json::Value>,
}

impl From<RetryRow> for ManagedJobRetryResponse {
    fn from(row: RetryRow) -> Self {
        Self {
            id: row.id,
            intent_id: row.intent_id,
            repo_id: row.repo_id,
            task_id: row.task_id,
            attempt: row.attempt,
            parent_run_id: row.parent_run_id,
            child_run_id: row.child_run_id,
            operation_key: row.operation_key,
            profile_id: row.profile_id,
            profile_version: row.profile_version as u32,
            profile_attempt: row.profile_attempt,
            escalation_level: row.escalation_level,
            root_profile_id: row.root_profile_id,
            root_profile_version: row.root_profile_version as u32,
            state: row.state,
            last_error: row.last_error,
            active_time_remaining_seconds: row.active_time_remaining_seconds.and_then(|seconds| u64::try_from(seconds).ok()),
            process: row.process,
        }
    }
}

/// The run outcome that ends a coding chain because its task is too large for one attempt.
const NEEDS_DECOMPOSITION: &str = "needs_decomposition";

async fn provider_attempt_budget(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    intent_id: Uuid,
    run_id: Uuid,
    candidate: Option<(&str, i32)>,
) -> Result<(i64, Option<i32>), Error> {
    let (candidate_id, candidate_version) = candidate.map_or((None, None), |(id, version)| (Some(id), Some(version)));
    sqlx::query_as(
        "WITH RECURSIVE chain(run_id) AS (
             SELECT $2::uuid
             UNION
             SELECT retry.parent_run_id FROM chain
               JOIN managed_job_retry retry ON retry.child_run_id = chain.run_id AND retry.intent_id = $1
              WHERE retry.parent_run_id IS NOT NULL
         ), limits(value) AS (
             SELECT (version.body->>'max_provider_attempts')::integer
               FROM chain
               JOIN agent_run run ON run.id = chain.run_id
               JOIN repository repo ON repo.id = run.repo_id
               JOIN catalog_entity profile ON profile.org_id = repo.org_id AND profile.kind = 'profile' AND profile.slug = run.profile_id
               JOIN catalog_entity_version version ON version.entity_id = profile.id AND version.version = run.profile_version
              WHERE version.body->>'max_provider_attempts' ~ '^(100|[1-9][0-9]?)$'
             UNION ALL
             SELECT (version.body->>'max_provider_attempts')::integer
               FROM repository repo
               JOIN managed_job_intent intent ON intent.repo_id = repo.id
               JOIN catalog_entity profile ON profile.org_id = repo.org_id AND profile.kind = 'profile' AND profile.slug = $3
               JOIN catalog_entity_version version ON version.entity_id = profile.id AND version.version = $4
              WHERE intent.id = $1 AND $3 IS NOT NULL
                AND version.body->>'max_provider_attempts' ~ '^(100|[1-9][0-9]?)$'
         )
         SELECT
             (SELECT count(*) FROM chain
               JOIN agent_run run ON run.id = chain.run_id
               JOIN agent_run_failure failure ON failure.run_id = run.id
              WHERE failure.class = 'provider_unavailable'
                AND COALESCE(failure.data->>'limit_source', '') NOT IN ('deployment_budget', 'circuit_breaker'))::bigint,
             (SELECT min(value) FROM limits)",
    )
    .bind(intent_id)
    .bind(run_id)
    .bind(candidate_id)
    .bind(candidate_version)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| Error::Other(error.to_string()))
}

/// The outcome a worker reports for an attempt that verified the task was already done.
const VERIFIED_NOOP: &str = "verified_noop";

/// ACI28 / REQ-ACI-022: whether a `verified_noop` attempt is a legitimate result. It is when every check
/// the task declares (the required scenarios of the requirements its text names, bound to
/// `.platform/tasks.yaml`) has a Check Run the platform recorded on the commit the attempt started from,
/// completed green, with a passing test in its log. The worker's report says nothing here: the commit is the
/// one the platform's own `prove_task_evidence` call left in provenance, and `acceptance/*` Check Runs cannot
/// be written by any caller who reports checks. No such call, no declared check, or one that is not green is
/// not legitimate -- the attempt is a `no_edit` failure.
pub(crate) async fn verified_noop_is_legitimate(state: &AppState, repo_id: RepoId, run_id: Uuid) -> Result<bool, Error> {
    let base: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT run.agent_task_id,
                (SELECT p.resource_ref FROM agent_provenance p
                  WHERE p.agent_run_id = run.id AND p.repo_id = run.repo_id AND p.action = 'prove_task_evidence'
                  ORDER BY p.created_at, p.id LIMIT 1)
           FROM agent_run run WHERE run.id = $1 AND run.repo_id = $2",
    ).bind(run_id).bind(repo_id.as_uuid()).fetch_optional(&state.db_pool).await.map_err(|e| Error::Other(e.to_string()))?;
    let Some((Some(task_id), Some(base_sha))) = base else { return Ok(false) };
    let sha = common::Oid::new(base_sha).map_err(|e| Error::Other(format!("provenance holds an invalid base sha: {e}")))?;
    let declared = match agentgw::declared_task_checks_at(state.git_backend.as_ref(), &state.db_pool, repo_id, task_id, &sha).await {
        Ok(agentgw::DeclaredTaskChecks::Declared(checks)) => checks,
        Ok(_) => return Ok(false),
        Err(e) => return Err(Error::Other(format!("the task's declared checks could not be read: {e}"))),
    };
    let recorded = state.check_runs.list_check_runs(repo_id, &sha).await?;
    let detail = |run: &metadata::CheckRun, key: &str| run.details.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    Ok(declared.iter().all(|(_capability, execution)| {
        let binding = &execution.binding;
        let context = format!("{}{}/{}", agentgw::ACCEPTANCE_CHECK_PREFIX, binding.scenario_key, binding.context.clone().unwrap_or_default());
        recorded.iter().find(|run| run.context == context).is_some_and(|run| {
            run.status == metadata::CheckStatus::Completed
                && run.conclusion == Some(metadata::CheckConclusion::Success)
                && detail(run, "implementation_sha").as_deref() == Some(sha.as_str())
                && detail(run, "scenario_key").as_deref() == Some(binding.scenario_key.as_str())
                && detail(run, "requirement_id").as_deref() == Some(binding.requirement_id.as_str())
                && detail(run, "task_id").as_deref().is_some_and(|id| !id.is_empty() && Some(id) == binding.task_id.as_deref())
                && matches!(agent_controller_core::evidence::evidence_verdict(0, detail(run, "logs").as_deref().unwrap_or("")), agent_controller_core::evidence::EvidenceVerdict::Green(_))
        })
    }))
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
// Existing transaction composition keeps scope, version and actor parameters explicit.
#[allow(clippy::too_many_arguments)]
async fn reserve_retry_in_db(
    pool: &sqlx::PgPool, repo_id: RepoId, intent_id: Uuid, expected_run_id: Uuid,
    max_attempts: u32, escalation_depth: u32, escalation_profile: Option<&RetryEscalationProfile>,
    noop_is_legitimate: bool,
) -> Result<ReserveManagedRetryResponse, Error> {
    reserve_retry_paused(pool, repo_id, intent_id, expected_run_id, max_attempts, escalation_depth, escalation_profile, noop_is_legitimate, DEFAULT_PROVIDER_RETRY_DELAY_SECONDS, DEFAULT_MODEL_LIMIT_WAIT_SECONDS).await
}

// Deliberate: the reservation takes the chain's whole decision as arguments, as `reserve_retry_in_db` does.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn reserve_retry_paused(
    pool: &sqlx::PgPool, repo_id: RepoId, intent_id: Uuid, expected_run_id: Uuid,
    max_attempts: u32, escalation_depth: u32, escalation_profile: Option<&RetryEscalationProfile>,
    noop_is_legitimate: bool, provider_retry_delay_seconds: u32, model_limit_wait_seconds: u32,
) -> Result<ReserveManagedRetryResponse, Error> {
    reserve_retry_paused_with_active_time(
        pool, repo_id, intent_id, expected_run_id, max_attempts, escalation_depth,
        escalation_profile, noop_is_legitimate, provider_retry_delay_seconds, model_limit_wait_seconds, None,
    ).await
}

#[allow(clippy::too_many_arguments)]
async fn reserve_retry_paused_with_active_time(
    pool: &sqlx::PgPool, repo_id: RepoId, intent_id: Uuid, expected_run_id: Uuid,
    max_attempts: u32, escalation_depth: u32, escalation_profile: Option<&RetryEscalationProfile>,
    noop_is_legitimate: bool, provider_retry_delay_seconds: u32, model_limit_wait_seconds: u32,
    max_active_time_seconds: Option<u64>,
) -> Result<ReserveManagedRetryResponse, Error> {
    if max_attempts == 0 || max_attempts > 100 { return Err(Error::InvalidInput("max_attempts must be between 1 and 100".into())); }
    if escalation_depth > 1 { return Err(Error::InvalidInput("escalation_depth must be between 0 and 1".into())); }
    if escalation_profile.is_some_and(|p| p.profile_id.trim().is_empty() || p.profile_version == 0 || p.max_attempts == 0 || p.max_attempts > 100) {
        return Err(Error::InvalidInput("escalation profile identity and max_attempts are invalid".into()));
    }
    let mut tx = pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
    let current = sqlx::query_as::<_, (Uuid, Uuid, String, i32, Option<Uuid>, String, String, Option<String>, String, i32, Option<String>)>(
        "SELECT intent.repo_id, intent.task_id, intent.dedup_key, intent.attempt, intent.run_id,
                task.status, run.status, run.outcome, COALESCE(run.profile_id, intent.profile_id),
                COALESCE(run.profile_version, intent.profile_version), run.summary
           FROM managed_job_intent intent JOIN agent_task task ON task.id = intent.task_id
           JOIN agent_run run ON run.id = $3
          WHERE intent.id = $1 AND intent.repo_id = $2 AND run.repo_id = $2 FOR UPDATE OF intent FOR SHARE OF task, run"
    ).bind(intent_id).bind(repo_id.as_uuid()).bind(expected_run_id)
     .fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?
     .ok_or_else(|| Error::NotFound("managed Job intent or terminal run not found".into()))?;
    let (found_repo, task_id, dedup_key, initial_attempt, latest_run_id, task_status, run_status, outcome, current_profile_id, current_profile_version, run_summary) = current;
    if found_repo != repo_id.as_uuid() || latest_run_id != Some(expected_run_id) {
        return Err(Error::Conflict("managed retry parent is no longer the intent's latest run".into()));
    }
    let execution_status: Option<String> = sqlx::query_scalar(
        "SELECT execution.status FROM agent_task task
         JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
         WHERE task.id = $1 FOR SHARE OF execution",
    ).bind(task_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    if execution_status.as_deref().is_some_and(|status| status != "active") {
        return Err(Error::Conflict("product-process execution is pausing or paused; managed retry is held".into()));
    }
    if let Some(existing) = sqlx::query_as::<_, RetryRow>(
        "SELECT id, intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id,
                operation_key, profile_id, profile_version, profile_attempt, escalation_level,
                root_profile_id, root_profile_version, state, last_error, active_time_remaining_seconds
           FROM managed_job_retry WHERE intent_id = $1 AND parent_run_id = $2"
    ).bind(intent_id).bind(expected_run_id)
        .fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))? {
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        // A retry that a cancel ended is not a reservation: answering "reserved" for it would hand the controller a run identity that is
        // already cancelled (REQ-PLW-018: a late timeout of the old run on a cancelled task starts nothing).
        if existing.state == "cancelled" {
            return Ok(ReserveManagedRetryResponse { decision: "not_retryable".into(), retry: None, blocked_task: None });
        }
        return Ok(ReserveManagedRetryResponse { decision: if existing.state == "exhausted" { "exhausted" } else { "retry_reserved" }.into(), retry: Some(existing.into()), blocked_task: None });
    }
    // A chain already stopped for decomposition -- by the worker (`task_too_large`) or by an
    // earlier call of this function -- reserves nothing, including escalation (REQ-ACI-017).
    if outcome.as_deref() == Some(NEEDS_DECOMPOSITION) {
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        return Ok(ReserveManagedRetryResponse { decision: NEEDS_DECOMPOSITION.into(), retry: None, blocked_task: None });
    }
    // A verified no-op is judged by the task's evidence (REQ-ACI-022): legitimate, it ends the chain;
    // otherwise the attempt did nothing and is the failure `no_edit`, and the chain goes on as after `failed`.
    let noop = outcome.as_deref() == Some(VERIFIED_NOOP) && matches!(run_status.as_str(), "completed" | "failed");
    let failed = run_status == "failed" && outcome.as_deref() == Some("failed");
    if task_status != "in_progress" || !(failed || noop) || (noop && noop_is_legitimate) {
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        return Ok(ReserveManagedRetryResponse { decision: "not_retryable".into(), retry: None, blocked_task: None });
    }
    if noop {
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'no_edit', $2) ON CONFLICT (run_id) DO NOTHING")
            .bind(expected_run_id)
            .bind(serde_json::json!({ "reclassified_from": VERIFIED_NOOP, "reason": "no Check Run the platform recorded shows the task's declared check passing on the attempt's base commit" }))
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    }
    // A request larger than the whole token limit of its deployment is built again by every attempt, and no window admits
    // it: the chain stops here, without a try, an escalation or a wait, and says by how much the request is too large.
    let too_large: Option<serde_json::Value> = sqlx::query_scalar("SELECT data FROM agent_run_failure WHERE run_id = $1 AND class = 'request_too_large'")
        .bind(expected_run_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    if let Some(data) = too_large {
        let stopped = match (data.get("needed_tokens").and_then(serde_json::Value::as_u64), data.get("token_limit").and_then(serde_json::Value::as_u64)) {
            (Some(needed), Some(limit)) => format!("the model request needs {needed} tokens, more than the whole deployment token limit of {limit}; no retry can fit it"),
            _ => "the model request is larger than the whole deployment token limit; no retry can fit it".to_owned(),
        };
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked', last_error = $3, updated_at = now() WHERE id = $1 AND repo_id = $2")
            .bind(intent_id).bind(repo_id.as_uuid()).bind(&stopped).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("UPDATE managed_job_retry SET state = 'exhausted', updated_at = now() WHERE intent_id = $1 AND child_run_id = $2")
            .bind(intent_id).bind(expected_run_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        return Ok(ReserveManagedRetryResponse { decision: "exhausted".into(), retry: None, blocked_task: None });
    }
    let active_time_remaining_seconds = if let Some(limit) = max_active_time_seconds {
        if limit == 0 || limit > i64::MAX as u64 {
            return Err(Error::InvalidInput("max_active_time_seconds must be between 1 and i64::MAX".into()));
        }
        let (run_count, missing_count, spent_seconds): (i64, i64, i64) = sqlx::query_as(
            "WITH RECURSIVE chain(run_id) AS (
                 SELECT $1::uuid
                 UNION
                 SELECT retry.parent_run_id
                   FROM managed_job_retry retry JOIN chain ON retry.child_run_id = chain.run_id
                  WHERE retry.intent_id = $2
             )
             SELECT count(run.id)::bigint,
                    count(*) FILTER (WHERE run.id IS NULL OR run.started_at IS NULL OR run.finished_at IS NULL)::bigint,
                    COALESCE(ceil(sum(GREATEST(extract(epoch FROM (run.finished_at - run.started_at)), 0))), 0)::bigint
               FROM chain LEFT JOIN agent_run run ON run.id = chain.run_id AND run.repo_id = $3"
        ).bind(expected_run_id).bind(intent_id).bind(repo_id.as_uuid())
         .fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if run_count == 0 || missing_count > 0 {
            let message = format!("active-time budget is unknown: {missing_count} run(s) in the retry chain lack start or finish timestamps; retry stopped");
            sqlx::query("UPDATE managed_job_intent SET state = 'blocked', last_error = $3, updated_at = now() WHERE id = $1 AND repo_id = $2")
                .bind(intent_id).bind(repo_id.as_uuid()).bind(&message).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            sqlx::query("UPDATE managed_job_retry SET state = 'exhausted', last_error = $3, updated_at = now() WHERE intent_id = $1 AND child_run_id = $2")
                .bind(intent_id).bind(expected_run_id).bind(&message).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
            return Ok(ReserveManagedRetryResponse { decision: "exhausted".into(), retry: None, blocked_task: None });
        }
        if spent_seconds >= limit as i64 {
            let message = format!("active-time budget exhausted: {spent_seconds}s used of {limit}s; retry stopped");
            sqlx::query("UPDATE managed_job_intent SET state = 'blocked', last_error = $3, updated_at = now() WHERE id = $1 AND repo_id = $2")
                .bind(intent_id).bind(repo_id.as_uuid()).bind(&message).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            sqlx::query("UPDATE managed_job_retry SET state = 'exhausted', last_error = $3, updated_at = now() WHERE intent_id = $1 AND child_run_id = $2")
                .bind(intent_id).bind(expected_run_id).bind(&message).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
            return Ok(ReserveManagedRetryResponse { decision: "exhausted".into(), retry: None, blocked_task: None });
        }
        Some(limit - spent_seconds as u64)
    } else {
        None
    };
    let active_time_remaining_seconds_db = active_time_remaining_seconds
        .map(|seconds| i64::try_from(seconds).map_err(|_| Error::InvalidInput("active-time remaining seconds exceed the database range".into())))
        .transpose()?;
    let prior: Option<(i32, i32, String, i32, Uuid)> = sqlx::query_as(
        "SELECT profile_attempt, escalation_level, root_profile_id, root_profile_version, parent_run_id FROM managed_job_retry WHERE intent_id = $1 AND child_run_id = $2"
    ).bind(intent_id).bind(expected_run_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    let parent_run_id = prior.as_ref().map(|prior| prior.4);
    let (profile_attempt, escalation_level, root_profile_id, root_profile_version) = prior
        .map(|(attempt, level, root_id, root_version, _)| (attempt, level, root_id, root_version))
        .unwrap_or((1, 0, current_profile_id.clone(), current_profile_version));
    // REQ-ACI-017 / ACI27: two refused plans in a row count within one profile. The run is not the
    // first attempt of its profile, so its parent ran on the same profile; the first attempt of an
    // escalation profile never continues a streak from the weaker one.
    let plan_invalid_in_a_row = match parent_run_id {
        Some(parent) if profile_attempt >= 2 => sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM agent_run_failure WHERE run_id IN ($1, $2) AND class = 'plan_invalid'"
        ).bind(expected_run_id).bind(parent).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))? == 2,
        _ => false,
    };
    let global_attempt: i32 = sqlx::query_scalar("SELECT GREATEST($2, COALESCE(max(attempt), $2)) FROM managed_job_retry WHERE intent_id = $1")
        .bind(intent_id).bind(initial_attempt).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    let escalation = if escalation_level < escalation_depth as i32 {
        match escalation_profile {
            Some(profile) if profile.profile_id.trim() != current_profile_id && profile.profile_id.trim() != root_profile_id => {
                Some((profile.profile_id.trim().to_owned(), profile.profile_version as i32, 1, escalation_level + 1))
            }
            Some(_) => return Err(Error::InvalidInput("escalation profile must differ from the current and root profiles".into())),
            None => None,
        }
    } else { None };
    // A parent that failed because its model provider could not answer: the retry waits, and the end of the chain
    // says so instead of blaming the limits. Waiting for the provider is not a try of the profile: the retry stays on
    // the same profile attempt, without escalation, until the chain has waited too often in a row.
    let provider_failure: Option<serde_json::Value> = sqlx::query_scalar("SELECT data FROM agent_run_failure WHERE run_id = $1 AND class = 'provider_unavailable'")
        .bind(expected_run_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    let waits_in_a_row: i64 = if provider_failure.is_some() {
        sqlx::query_scalar(
            "WITH RECURSIVE walk(run_id) AS (
                 SELECT $2::uuid
                 UNION ALL
                 SELECT r.parent_run_id FROM walk JOIN managed_job_retry r ON r.child_run_id = walk.run_id AND r.intent_id = $1
                  WHERE r.parent_run_id IS NOT NULL
                    AND EXISTS (SELECT 1 FROM agent_run_failure f WHERE f.run_id = walk.run_id AND f.class = 'provider_unavailable')
             )
             SELECT count(*) FROM walk w WHERE EXISTS (SELECT 1 FROM agent_run_failure f WHERE f.run_id = w.run_id AND f.class = 'provider_unavailable')"
        ).bind(intent_id).bind(expected_run_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?
    } else { 0 };
    // REQ-ACI-025: the chain's whole wait on model limits, the sum of its reservations' own pauses. A failure of the
    // attempt's own work does not reset it. The limit is the smaller of the profile's and the repository's
    // (`repository_wait_limit_seconds`, from the failure); zero means the provider's failure spends a try as before.
    let waited_seconds: i64 = sqlx::query_scalar::<_, f64>(
        "SELECT COALESCE(SUM(EXTRACT(EPOCH FROM (not_before - created_at)))::float8, 0) FROM managed_job_retry WHERE intent_id = $1 AND not_before IS NOT NULL"
    ).bind(intent_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?.round() as i64;
    let repository_limit = provider_failure.as_ref().and_then(|data| data["repository_wait_limit_seconds"].as_i64()).filter(|seconds| *seconds >= 0);
    let limit = repository_limit.map_or(i64::from(model_limit_wait_seconds), |seconds| seconds.min(i64::from(model_limit_wait_seconds)));
    let remaining = (limit - waited_seconds).max(0);
    let waiting_for_provider = provider_failure.is_some() && limit > 0 && remaining > 0;
    let wait_spent = provider_failure.is_some() && limit > 0 && remaining == 0;
    // REQ-MAR-016: the attempt spent its whole model-round budget without reaching a terminal result
    // (`class = 'stuck'`, the worker's `data.budget = 'rounds'`). Retrying the same profile repeats the
    // budget the attempt's own failure data says the chain will not repeat: the chain escalates at once
    // when a stronger profile is offered, and ends honestly when one is not -- the one escalation the
    // root profile's depth allows is spent by that escalation, so a second exhaustion ends the chain.
    let rounds_exhausted: bool = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM agent_run_failure WHERE run_id = $1 AND class = 'stuck' AND data->>'budget' = 'rounds'"
    ).bind(expected_run_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))? > 0;
    // Two refused plans in a row end this profile's share of the chain without spending the rest.
    let mut next = if waiting_for_provider {
        Some((current_profile_id, current_profile_version, profile_attempt, escalation_level))
    } else if rounds_exhausted || plan_invalid_in_a_row || wait_spent {
        escalation
    } else if profile_attempt < max_attempts as i32 {
        Some((current_profile_id, current_profile_version, profile_attempt + 1, escalation_level))
    } else { escalation };
    let mut provider_limit_exhausted = None;
    if provider_failure.as_ref().is_some_and(|data| !matches!(data["limit_source"].as_str(), Some("deployment_budget" | "circuit_breaker"))) {
        let candidate = next.as_ref().map(|(profile_id, version, _, _)| (profile_id.as_str(), *version));
        let (provider_failures, provider_limit) = provider_attempt_budget(&mut tx, intent_id, expected_run_id, candidate).await?;
        if provider_limit.is_some_and(|limit| provider_failures >= i64::from(limit)) {
            provider_limit_exhausted = provider_limit.map(|limit| (provider_failures, limit));
            next = None;
        }
    }
    if next.is_none() && plan_invalid_in_a_row {
        // On the last profile the streak says the task, not the model, is the problem: stop the
        // chain, block the task for decomposition and leave the request in the run's summary.
        let request = decomposition_request(parent_run_id.unwrap_or(expected_run_id), expected_run_id, run_summary.as_deref());
        sqlx::query("UPDATE agent_run SET outcome = $2, summary = $3, updated_at = now() WHERE id = $1")
            .bind(expected_run_id).bind(NEEDS_DECOMPOSITION).bind(&request).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let blocked = sqlx::query(
            "UPDATE agent_task SET status = 'blocked', blocked_reason = 'decomposition', claimed_by = NULL, claimed_at = NULL, updated_at = now() \
             WHERE id = $1 AND status = 'in_progress'"
        ).bind(task_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?.rows_affected() == 1;
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked', last_error = 'two refused plans in a row on the last profile: the task needs decomposition', updated_at = now() WHERE id = $1 AND repo_id = $2")
            .bind(intent_id).bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("UPDATE managed_job_retry SET state = 'exhausted', updated_at = now() WHERE intent_id = $1 AND child_run_id = $2")
            .bind(intent_id).bind(expected_run_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        return Ok(ReserveManagedRetryResponse { decision: NEEDS_DECOMPOSITION.into(), retry: None, blocked_task: blocked.then_some(task_id) });
    }
    // REQ-MAR-016: whether the reservation being built is the one escalation of an exhausted rounds
    // budget -- captured before `next` is consumed by the reservation below.
    let escalated_on_rounds = rounds_exhausted && next.as_ref().is_some_and(|(_, _, _, level)| *level > escalation_level);
    let Some((next_profile_id, next_profile_version, next_profile_attempt, next_escalation)) = next else {
        let exhausted = if let Some((count, limit)) = provider_limit_exhausted {
            format!("provider attempts exhausted ({count} of {limit})")
        } else if wait_spent {
            format!("the model limit wait is spent: {waited_seconds} of {limit} seconds waited for the model provider")
        } else if provider_failure.is_some() {
            "the model provider was unavailable on the last attempt and the profile's attempt limits are exhausted".to_owned()
        } else if rounds_exhausted {
            "the model-round budget was exhausted without a terminal result and no stronger profile is offered; the chain does not repeat an exhausted budget".to_owned()
        } else {
            "managed retry profile attempt and escalation limits exhausted".to_owned()
        };
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked', last_error = $3, updated_at = now() WHERE id = $1 AND repo_id = $2")
            .bind(intent_id).bind(repo_id.as_uuid()).bind(&exhausted).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if let Some(prev) = sqlx::query_scalar::<_, Uuid>("SELECT id FROM managed_job_retry WHERE intent_id = $1 AND child_run_id = $2")
            .bind(intent_id).bind(expected_run_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))? {
            sqlx::query("UPDATE managed_job_retry SET state = 'exhausted', updated_at = now() WHERE id = $1").bind(prev).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        return Ok(ReserveManagedRetryResponse { decision: "exhausted".into(), retry: None, blocked_task: None });
    };
    if global_attempt >= 100 { return Err(Error::Conflict("managed retry global safety limit exhausted".into())); }
    let attempt = global_attempt + 1;
    let child_run_id = Uuid::new_v4();
    let operation_key = format!("{dedup_key}:attempt-{attempt}");
    // The provider's own `Retry-After` if the failure carries one, else the profile's setting; never beyond the cap.
    // With no word from the provider the pause doubles with each wait in a row, so a limit that lasts a day is
    // outlasted by a few waits and not by a hundred short ones.
    // A wait is never longer than what the chain has left of its limit.
    let pause_seconds: Option<i64> = provider_failure.as_ref().filter(|_| waiting_for_provider).map(|data| {
        data["retry_after_seconds"].as_i64().filter(|seconds| *seconds > 0)
            .unwrap_or_else(|| i64::from(provider_retry_delay_seconds).saturating_mul(1_i64 << (waits_in_a_row - 1).clamp(0, 20)))
            .min(remaining)
    });
    let waiting = pause_seconds.map(|seconds| format!("the model provider's limit is reached; this attempt starts at {} (in {seconds} seconds), {waited_seconds} of {limit} seconds of the model limit wait spent", (chrono::Utc::now() + chrono::Duration::seconds(seconds)).format("%Y-%m-%d %H:%M UTC")));
    // REQ-MAR-016: the escalated reservation says why the attempt before it stopped, so the history keeps
    // the exhausted budget as a fact instead of presenting the escalation as a routine attempt.
    let last_error = waiting.or_else(|| rounds_exhausted.then(|| {
        if escalated_on_rounds {
            "escalated once: the previous attempt spent its whole model-round budget without a terminal result".to_owned()
        } else {
            "the model-round budget was exhausted without a terminal result and no stronger profile is offered".to_owned()
        }
    }));
    let retry = sqlx::query_as::<_, RetryRow>(
        "INSERT INTO managed_job_retry
            (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key,
             profile_id, profile_version, profile_attempt, escalation_level, root_profile_id, root_profile_version,
             not_before, last_error, wait_limit_seconds, active_time_remaining_seconds)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,
                 CASE WHEN $14::bigint IS NULL THEN NULL ELSE now() + ($14::bigint * interval '1 second') END, $15, $16::integer, $17::bigint)
         ON CONFLICT (intent_id, attempt) DO UPDATE SET updated_at = managed_job_retry.updated_at
         RETURNING id, intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id,
                   operation_key, profile_id, profile_version, profile_attempt, escalation_level,
                   root_profile_id, root_profile_version, state, last_error, active_time_remaining_seconds"
    ).bind(intent_id).bind(repo_id.as_uuid()).bind(task_id)
        .bind(attempt).bind(expected_run_id).bind(child_run_id).bind(&operation_key).bind(next_profile_id)
        .bind(next_profile_version).bind(next_profile_attempt).bind(next_escalation).bind(root_profile_id)
        .bind(root_profile_version).bind(pause_seconds).bind(last_error).bind(pause_seconds.map(|_| limit))
        .bind(active_time_remaining_seconds_db).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    // REQ-ACI-028 (design §6): a failure that named its reset time pauses the intent's deployment until then. A later
    // pause extends the current one; an earlier one never shortens it. A failure without a reset time pauses nothing.
    let named_reset = provider_failure.as_ref().and_then(|data| data["retry_after_seconds"].as_i64()).is_some_and(|seconds| seconds > 0);
    let deployment = sqlx::query_scalar::<_, Option<Uuid>>("SELECT deployment_catalog_entity_id FROM managed_job_intent WHERE id = $1")
        .bind(intent_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    if let (Some(seconds), Some(deployment), true) = (pause_seconds, deployment, named_reset) {
        let source = match provider_failure.as_ref().and_then(|data| data["limit_source"].as_str()) {
            Some("provider_header") => "provider_header",
            Some("deployment_budget") => "deployment_budget",
            Some("circuit_breaker") => "circuit_breaker",
            _ => "provider_body",
        };
        sqlx::query(
            "INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source, set_by_run_id)
             VALUES ($1, now() + ($2::bigint * interval '1 second'), $3, $4)
             ON CONFLICT (deployment_catalog_entity_id) DO UPDATE SET
                 paused_until = GREATEST(model_deployment_pause.paused_until, EXCLUDED.paused_until),
                 limit_source = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN EXCLUDED.limit_source ELSE model_deployment_pause.limit_source END,
                 set_by_run_id = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN EXCLUDED.set_by_run_id ELSE model_deployment_pause.set_by_run_id END,
                 lifted_by = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN NULL ELSE model_deployment_pause.lifted_by END,
                 lifted_at = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN NULL ELSE model_deployment_pause.lifted_at END,
                 updated_at = now()",
        ).bind(deployment).bind(seconds).bind(source).bind(expected_run_id)
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    }
    sqlx::query("UPDATE managed_job_retry SET state = 'finished', updated_at = now() WHERE intent_id = $1 AND child_run_id = $2 AND state = 'job_created'")
        .bind(intent_id).bind(expected_run_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    sqlx::query("UPDATE managed_job_intent SET state = 'blocked', last_error = 'managed retry is tracked by the durable retry ledger', updated_at = now() WHERE id = $1 AND repo_id = $2")
        .bind(intent_id).bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
    if pause_seconds.is_some() {
        metadata::agent_task_event::record_start_diagnostic_in(
            &mut tx, repo_id.as_uuid(), task_id, "managed-controller", None,
            &agent_controller_core::start_diagnostics::StartDiagnosticRequest {
                operation_key: operation_key.clone(),
                code: agent_controller_core::start_diagnostics::StartDiagnosticCode::ProviderLimit,
                run_id: Some(child_run_id.to_string()),
            },
        ).await?;
    }
    tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
    Ok(ReserveManagedRetryResponse { decision: "retry_reserved".into(), retry: Some(retry.into()), blocked_task: None })
}

pub async fn reserve_retry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, intent_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<ReserveManagedRetryRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let noop_is_legitimate = match sqlx::query_scalar::<_, Option<String>>("SELECT outcome FROM agent_run WHERE id = $1 AND repo_id = $2")
        .bind(request.expected_run_id).bind(repo_id.as_uuid()).fetch_optional(&state.db_pool).await
    {
        Ok(Some(Some(outcome))) if outcome == VERIFIED_NOOP => match verified_noop_is_legitimate(&state, repo_id, request.expected_run_id).await {
            Ok(legitimate) => legitimate,
            Err(error) => return error_response(error),
        },
        Ok(_) => false,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    match reserve_retry_paused_with_active_time(
        &state.db_pool,
        repo_id,
        intent_id,
        request.expected_run_id,
        request.max_attempts,
        request.escalation_depth,
        request.escalation_profile.as_ref(),
        noop_is_legitimate,
        request.provider_retry_delay_seconds.unwrap_or(DEFAULT_PROVIDER_RETRY_DELAY_SECONDS),
        request.max_model_limit_wait_seconds.unwrap_or(DEFAULT_MODEL_LIMIT_WAIT_SECONDS).min(MAX_MODEL_LIMIT_WAIT_SECONDS),
        request.max_active_time_seconds,
    )
    .await
    {
        Ok(response) => {
            if let Some(task_id) = response.blocked_task {
                match state.agent_tasks.get(task_id).await {
                    Ok(task) => crate::agent_tasks::publish_task_status_changed(&state, &task, "in_progress").await,
                    Err(error) => tracing::warn!(%error, %task_id, "a task blocked for decomposition could not be read to announce it"),
                }
            }
            Json(response).into_response()
        }
        Err(error) => error_response(error),
    }
}

/// Sets a retry's state. With `expected_state` the update applies only if the retry is still in that state (compare and
/// set): two controller replicas reconcile the same retry, and the one that lost the race to create its run reports
/// `blocked` from the state it saw (`reserved`); once the winner has moved the retry on, that report must not overwrite
/// the winner's `job_created`, or the retry leaves the due list and the chain stalls (live stand 2026-10-01). When it
/// does not apply the row is returned as it stands. `None`: no such retry.
async fn set_retry_state(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, repo_id: RepoId, retry_id: Uuid, state: &str, last_error: Option<&str>, expected_state: Option<&str>,
) -> Result<Option<RetryRow>, sqlx::Error> {
    if let Some(row) = sqlx::query_as::<_, RetryRow>(
        "UPDATE managed_job_retry SET state = $3, last_error = $4, updated_at = now()
          WHERE id = $1 AND repo_id = $2 AND ($5::text IS NULL OR state = $5)
      RETURNING id, intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id,
                operation_key, profile_id, profile_version, profile_attempt, escalation_level, root_profile_id, root_profile_version, state, last_error, active_time_remaining_seconds",
    )
    .bind(retry_id).bind(repo_id.as_uuid()).bind(state).bind(last_error).bind(expected_state)
    .fetch_optional(&mut **tx).await? {
        return Ok(Some(row));
    }
    sqlx::query_as::<_, RetryRow>(
        "SELECT id, intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id,
                operation_key, profile_id, profile_version, profile_attempt, escalation_level, root_profile_id, root_profile_version, state, last_error, active_time_remaining_seconds
           FROM managed_job_retry WHERE id = $1 AND repo_id = $2",
    )
    .bind(retry_id).bind(repo_id.as_uuid())
    .fetch_optional(&mut **tx).await
}

pub async fn update_retry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, retry_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<UpdateManagedRetryRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if !matches!(request.state.as_str(), "reserved" | "run_created" | "job_created" | "blocked" | "finished") {
        return error_response(Error::InvalidInput("invalid managed retry state".into()));
    }
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let row = match set_retry_state(&mut tx, repo_id, retry_id, &request.state, request.last_error.as_deref(), request.expected_state.as_deref()).await {
        Ok(Some(row)) => row,
        Ok(None) => return error_response(Error::NotFound("managed retry not found".into())),
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    // A report made from a state the retry has left changes nothing else either.
    if row.state != request.state {
        return Json(ManagedJobRetryResponse::from(row)).into_response();
    }
    if request.state == "run_created"
        && let Err(error) = sqlx::query(
            "UPDATE managed_job_intent
                SET run_id = $3, attempt = $4, profile_id = $5, profile_version = $6, updated_at = now()
              WHERE id = $1 AND repo_id = $2 AND state = 'blocked'",
        )
        .bind(row.intent_id)
        .bind(repo_id.as_uuid())
        .bind(row.child_run_id)
        .bind(row.attempt)
        .bind(&row.profile_id)
        .bind(row.profile_version)
        .execute(&mut *tx)
        .await {
            return error_response(Error::Other(error.to_string()));
        }
    if let Err(error) = tx.commit().await {
        return error_response(Error::Other(error.to_string()));
    }
    Json(ManagedJobRetryResponse::from(row)).into_response()
}

/// `POST /repos/{id}/tasks/{task_id}/resume-wait` -- `write`, human credentials only (REQ-ACI-029). "Continue now" for a
/// task whose chain waits for a model limit: its waiting retries become due at once, and the pause of the deployments
/// they wait on is lifted by the person. No attempt is spent. An agent token is refused -- a chain must not be able to
/// lift the limit its own failure set.
pub async fn resume_wait(State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authorize(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a person may continue a task that waits for a model limit").into_response();
    }
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    // Same lock as `reserve_retry_paused`: a pause or cancel accepted before this point is seen, one after waits for us.
    let execution_status: Option<String> = match sqlx::query_scalar(
        "SELECT execution.status FROM agent_task task
         JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
         WHERE task.id = $1 AND task.repo_id = $2 FOR SHARE OF execution",
    ).bind(task_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await {
        Ok(status) => status,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if execution_status.as_deref().is_some_and(|status| status != "active") {
        return error_response(Error::Conflict("product-process execution is not active; the waiting retry stays held until it resumes".into()));
    }
    let retries_resumed: i64 = match sqlx::query_scalar(
        "WITH resumed AS (
             UPDATE managed_job_retry SET not_before = now(), updated_at = now()
              WHERE repo_id = $1 AND task_id = $2 AND state IN ('reserved', 'run_created')
          RETURNING 1)
         SELECT count(*) FROM resumed",
    )
    .bind(repo_id.as_uuid())
    .bind(task_id)
    .fetch_one(&mut *tx)
    .await {
        Ok(count) => count,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if retries_resumed == 0 {
        return error_response(Error::Conflict("the task does not wait for a model limit".into()));
    }
    let lifted: Vec<Uuid> = match sqlx::query_scalar(
        "UPDATE model_deployment_pause SET lifted_by = $3, lifted_at = now(), updated_at = now()
          WHERE paused_until > now() AND lifted_at IS NULL
            AND deployment_catalog_entity_id IN (
                SELECT intent.deployment_catalog_entity_id FROM managed_job_intent intent
                 WHERE intent.repo_id = $1 AND intent.task_id = $2 AND intent.deployment_catalog_entity_id IS NOT NULL)
        RETURNING deployment_catalog_entity_id",
    )
    .bind(repo_id.as_uuid())
    .bind(task_id)
    .bind(&claims.subject)
    .fetch_all(&mut *tx)
    .await {
        Ok(ids) => ids,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let pauses_lifted = lifted.len() as u64;
    // REQ-PLW-017 (D17, the user's answer of 2026-10-14): lifting the pause by hand also closes the breaker of the deployment and ends its
    // series. The generation moves on, so the answer of a probe or of a request that was in flight cannot re-open or heal anything.
    // Under the lock admission and receipts take, so a request being admitted sees the breaker either before or after, never half.
    let mut breakers_closed = 0u64;
    for deployment in &lifted {
        if let Err(error) = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))").bind(deployment).execute(&mut *tx).await {
            return error_response(Error::Other(error.to_string()));
        }
        match sqlx::query(
            "UPDATE model_deployment_breaker SET state = 'closed', consecutive_failures = 0, generation = generation + 1, cooldown_until = NULL,
                    probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
              WHERE deployment_catalog_entity_id = $1 AND (state <> 'closed' OR consecutive_failures > 0)",
        ).bind(deployment).execute(&mut *tx).await {
            Ok(result) => breakers_closed += result.rows_affected(),
            Err(error) => return error_response(Error::Other(error.to_string())),
        }
    }
    if let Err(error) = tx.commit().await {
        return error_response(Error::Other(error.to_string()));
    }
    Json(serde_json::json!({ "retries_resumed": retries_resumed, "pauses_lifted": pauses_lifted, "breakers_closed": breakers_closed })).into_response()
}

/// The retries the controller reconciles, each with the process its chain is pinned to (REQ-ACI-020).
const LIST_DUE_RETRIES_SQL: &str = "SELECT retry.id, retry.intent_id, retry.repo_id, retry.task_id, retry.attempt,
                retry.parent_run_id, retry.child_run_id, retry.operation_key,
                retry.profile_id, retry.profile_version, retry.profile_attempt, retry.escalation_level,
                retry.root_profile_id, retry.root_profile_version, retry.state, retry.last_error,
                retry.active_time_remaining_seconds,
                (SELECT intent.process FROM managed_job_intent intent WHERE intent.id = retry.intent_id) AS process
           FROM managed_job_retry retry
          WHERE NOT EXISTS (SELECT 1 FROM agent_task held WHERE held.id = retry.task_id AND (held.execution_release = 'held'
                             OR EXISTS (SELECT 1 FROM repository_change rc WHERE rc.id = held.repository_change_id AND rc.execution_release = 'held')))
            AND NOT EXISTS (SELECT 1 FROM managed_task_recovery recovery
                             WHERE recovery.task_id = retry.task_id AND recovery.status <> 'confirmed')
            AND ((retry.state IN ('reserved', 'run_created') AND (retry.not_before IS NULL OR retry.not_before <= now())
                 AND NOT EXISTS (SELECT 1 FROM agent_task task JOIN product_process_execution execution
                                   ON execution.id = task.product_process_execution_id
                                 WHERE task.id = retry.task_id AND execution.status <> 'active')
                 AND NOT EXISTS (SELECT 1 FROM managed_job_intent intent JOIN model_deployment_pause pause
                                   ON pause.deployment_catalog_entity_id = intent.deployment_catalog_entity_id
                                 WHERE intent.id = retry.intent_id AND pause.paused_until > now() AND pause.lifted_at IS NULL))
             OR (retry.state = 'job_created' AND EXISTS (
                    SELECT 1 FROM agent_run
                     WHERE agent_run.id = retry.child_run_id
                       AND agent_run.status IN ('created', 'running', 'completed', 'failed', 'cancelled', 'timed_out')
                )))
          ORDER BY retry.updated_at, retry.id LIMIT 100";

pub async fn list_due_retries(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match sqlx::query_as::<_, RetryRow>(LIST_DUE_RETRIES_SQL)
    .fetch_all(&state.db_pool)
    .await {
        Ok(rows) => Json(rows.into_iter().map(ManagedJobRetryResponse::from).collect::<Vec<_>>()).into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}

/// REQ-MAR-001: the controller reports facts; metadata verifies all durable bindings.
pub async fn record_start_diagnostic(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, task_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<agent_controller_core::start_diagnostics::StartDiagnosticRequest>,
) -> Response {
    let claims = match authorize(&state, &headers, RepoId::new(repo_uuid)).await {
        Ok(claims) => claims, Err(response) => return response,
    };
    match metadata::agent_task_event::record_start_diagnostic(
        &state.db_pool, repo_uuid, task_id, &claims.subject, claims.agent_scope.agent_run_id, &request,
    ).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn record_dispatch_evaluation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, task_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<DispatchEvaluationRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if request.dedup_key.trim().is_empty()
        || !matches!(request.state.as_str(), "selected" | "waiting")
        || !request.explanation.is_object()
        || request.explanation.to_string().len() > 16_384
    {
        return error_response(Error::InvalidInput(
            "dispatch evaluation requires a dedup key, selected/waiting state, and an object explanation no larger than 16 KiB".into(),
        ));
    }
    let result = sqlx::query(
        "INSERT INTO managed_dispatch_evaluation (repo_id, task_id, dedup_key, state, explanation)
         SELECT $1, $2, $3, $4, $5
          WHERE EXISTS (SELECT 1 FROM agent_task WHERE id = $2 AND repo_id = $1)
         ON CONFLICT (repo_id, task_id, dedup_key) DO UPDATE
             SET state = EXCLUDED.state, explanation = EXCLUDED.explanation, updated_at = now()",
    )
    .bind(repo_id.as_uuid())
    .bind(task_id)
    .bind(request.dedup_key.trim())
    .bind(request.state)
    .bind(request.explanation)
    .execute(&state.db_pool)
    .await;
    match result {
        Ok(result) if result.rows_affected() == 1 => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => error_response(Error::NotFound("task not found in repository".into())),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}


pub async fn get_dispatch_evaluation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, task_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize_read(&state, &headers, repo_id).await {
        return response;
    }
    match agentgw::task_history::read_dispatch_evaluation(&state.db_pool, repo_id.as_uuid(), task_id).await {
        Ok(Some(evaluation)) => {
            let explanation = serde_json::json!({
                "reason": evaluation.reason,
                "excluded_candidates": evaluation.excluded_candidates,
            });
            Json(serde_json::json!({ "state": evaluation.state, "explanation": explanation, "updated_at": evaluation.updated_at })).into_response()
        }
        Ok(None) => error_response(Error::NotFound("dispatch evaluation not found".into())),
        Err(error) => error_response(error),
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod managed_retry_tests {
    use super::*;
    use metadata::{
        AgentRunRepository, AgentRunStatus, AgentRunUsageReport, AgentTaskPriority,
        AgentTaskRepository, NewAgentRun, PostgresAgentRunRepository,
        PostgresAgentTaskRepository,
    };
    use sqlx::PgPool;

    async fn fixture(pool: &PgPool) -> (RepoId, Uuid, Uuid) {
        fixture_for_profile(pool, "test-profile").await
    }

    /// A profile slug is unique platform-wide in the catalog, so a test that puts its profile into the
    /// catalog (`pin_profile_provider_limit`) needs a slug of its own, and the runs and the intent of
    /// its fixture must carry that slug.
    fn unique_slug(prefix: &str) -> String {
        format!("{prefix}-{}", &Uuid::new_v4().simple().to_string()[..12])
    }

    async fn fixture_for_profile(pool: &PgPool, profile: &str) -> (RepoId, Uuid, Uuid) {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("managed-retry-{repo_id}"))
            .bind(format!("/tmp/managed-retry-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();

        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(
            Uuid::new_v4(), repo_id, "managed retry test", "retry fixture",
            AgentTaskPriority::Normal, "controller", None, None, &[],
        ).await.unwrap();
        tasks.claim(task.id, "controller").await.unwrap();

        let run_id = Uuid::new_v4();
        let runs = PostgresAgentRunRepository::new(pool.clone());
        runs.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None,
            agent_task_id: Some(task.id), repository_change_id: None, parent_run_id: None,
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: None, profile_id: Some(profile.to_string()),
            profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        runs.transition(run_id, "controller", AgentRunStatus::Failed,
            Some("fixture terminal failure"), Some("failed"),
            &AgentRunUsageReport::default()).await.unwrap();

        let intent_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO managed_job_intent
                (id, repo_id, task_id, dedup_key, operation_key, profile_id,
                 profile_version, attempt, run_id, state, selection_explanation)
             VALUES ($1, $2, $3, $4, $5, $7, 1, 1, $6, 'job_created', '{}')",
        )
        .bind(intent_id).bind(repo_id.as_uuid()).bind(task.id)
        .bind(format!("retry-dedup-{intent_id}")).bind(format!("retry-op-{intent_id}"))
        .bind(run_id).bind(profile).execute(pool).await.unwrap();
        (repo_id, intent_id, run_id)
    }

    async fn pin_profile_provider_limit(pool: &PgPool, repo_id: RepoId, slug: &str, version: i32, limit: Option<i32>) {
        let org_id = Uuid::new_v4();
        let org_slug = format!("retry_{}", &org_id.simple().to_string()[..12]);
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(pool).await.unwrap();
        let entity_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'profile', $3, $4, 'test')")
            .bind(entity_id).bind(org_id).bind(slug).bind(version).execute(pool).await.unwrap();
        let body = limit.map_or_else(|| serde_json::json!({}), |value| serde_json::json!({"max_provider_attempts": value}));
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, $2, $3, 'test')")
            .bind(entity_id).bind(version).bind(body).execute(pool).await.unwrap();
    }

    async fn pending_intent_fixture(pool: &PgPool) -> (RepoId, Uuid, Uuid) {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("managed-lease-{repo_id}"))
            .bind(format!("/tmp/managed-lease-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        let task = PostgresAgentTaskRepository::new(pool.clone())
            .create(Uuid::new_v4(), repo_id, "managed lease test", "pending fixture", AgentTaskPriority::Normal, "author", None, None, &[])
            .await
            .unwrap();
        let intent_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO managed_job_intent
                (id, repo_id, task_id, dedup_key, operation_key, profile_id,
                 profile_version, attempt, state, selection_explanation)
             VALUES ($1, $2, $3, $4, $5, 'test-profile', 1, 1, 'pending', '{}')",
        )
        .bind(intent_id)
        .bind(repo_id.as_uuid())
        .bind(task.id)
        .bind(format!("lease-dedup-{intent_id}"))
        .bind(format!("lease-op-{intent_id}"))
        .execute(pool)
        .await
        .unwrap();
        (repo_id, task.id, intent_id)
    }

    #[tokio::test]
    async fn returning_a_foreign_deployment_intent_to_pending_releases_its_profile_slot() {
        let _sweep = crate::tests::GLOBAL_INTENT_SWEEP.lock().await;
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let local_repo = RepoId::generate();
        let foreign_repo = RepoId::generate();
        for repo_id in [local_repo, foreign_repo] {
            sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
                .bind(repo_id.as_uuid())
                .bind(format!("foreign-intent-{repo_id}"))
                .bind(format!("/tmp/foreign-intent-{repo_id}"))
                .execute(&pool)
                .await
                .unwrap();
        }
        let local_org = common::OrgId::generate();
        let foreign_org = common::OrgId::generate();
        state.organizations.create_organization(local_org, None, "Local Intent", common::OrgSlug::new(format!("local_intent_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        state.organizations.create_organization(foreign_org, None, "Foreign Intent", common::OrgSlug::new(format!("foreign_intent_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = CASE id WHEN $1 THEN $3 WHEN $2 THEN $4 END WHERE id IN ($1, $2)")
            .bind(local_repo.as_uuid()).bind(foreign_repo.as_uuid()).bind(local_org.as_uuid()).bind(foreign_org.as_uuid())
            .execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, local_org, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        crate::tests::bind_and_invalidate(&state, foreign_org, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let basic = crate::tests::authenticated_as(&pool, "alice").await;
        let app = crate::build_app(state.clone());

        let deployment = |org_id: common::OrgId, slug: String| {
            let pool = pool.clone();
            async move {
                let id = Uuid::new_v4();
                sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                    .bind(id).bind(org_id.as_uuid()).bind(slug).execute(&pool).await.unwrap();
                sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{}', 'test')")
                    .bind(id).execute(&pool).await.unwrap();
                id
            }
        };
        let local_deployment = deployment(local_org, format!("local-{}", Uuid::new_v4().simple())).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let local_task = tasks.create(Uuid::new_v4(), local_repo, "local", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let foreign_task = tasks.create(Uuid::new_v4(), foreign_repo, "foreign", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let foreign_intent = Uuid::new_v4();
        let local_intent = Uuid::new_v4();
        for (intent_id, repo_id, task_id, deployment_id) in [
            (foreign_intent, foreign_repo, foreign_task.id, local_deployment),
            (local_intent, local_repo, local_task.id, local_deployment),
        ] {
            sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, selection_explanation, deployment_catalog_entity_id, max_concurrency) VALUES ($1, $2, $3, $4, $4, 'shared-propose', 1, 1, 'pending', '{}', $5, 1)")
                .bind(intent_id).bind(repo_id.as_uuid()).bind(task_id).bind(format!("foreign-intent-{intent_id}" )).bind(deployment_id)
                .execute(&pool).await.unwrap();
        }
        let lease_owner = Uuid::new_v4();
        assert_eq!(list_due_among(&pool, lease_owner, &[foreign_intent]).await.unwrap().len(), 1);
        assert!(list_due_among(&pool, Uuid::new_v4(), &[local_intent]).await.unwrap().is_empty(), "the foreign pending intent currently consumes the shared slug's only slot");

        let (status, response) = rest(&app, &basic, "POST", format!("/repos/{foreign_repo}/managed-job-intents/{foreign_intent}"), Some(serde_json::json!({
            "state": "pending", "last_error": "platform Agent Run creation returned HTTP 400 Bad Request",
            "lease_owner": lease_owner, "expected_state": "pending", "expected_run_id": null
        }))).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["state"], "blocked", "an intent whose deployment belongs to another organization must stop retrying");
        let (state_name, held_lease): (String, Option<Uuid>) = sqlx::query_as("SELECT state, lease_owner FROM managed_job_intent WHERE id = $1")
            .bind(foreign_intent).fetch_one(&pool).await.unwrap();
        assert_eq!(state_name, "blocked");
        assert_eq!(held_lease, None, "blocking the invalid intent releases its lease atomically");
        assert_eq!(list_due_among(&pool, Uuid::new_v4(), &[local_intent]).await.unwrap().len(), 1, "the local task gets the freed slot");
    }

    #[tokio::test]
    async fn concurrent_due_readers_reserve_one_intent_for_exactly_one_executor() {
        let _sweep = crate::tests::GLOBAL_INTENT_SWEEP.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, intent_id) = pending_intent_fixture(&pool).await;
        let repo_uuid = repo_id.as_uuid();
        let dispatch = |lease_owner| {
            let pool = pool.clone();
            async move {
                let due = list_due_intents(&pool, lease_owner).await.unwrap();
                if !due.iter().any(|intent| intent.id == intent_id) {
                    return None;
                }
                let run_id = Uuid::new_v4();
                PostgresAgentRunRepository::new(pool.clone()).create(NewAgentRun {
                    id: run_id, repo_id: RepoId::new(repo_uuid), system_id: None, spec_change_id: None,
                    agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: None,
                    subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
                    provider: None, model_id: None, profile_id: Some("test-profile".into()),
                    profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
                    model_secret_store: None, model_secret_name: None, model_secret_version: None,
                }).await.unwrap();
                PostgresAgentTaskRepository::new(pool).claim(task_id, "controller").await.unwrap();
                Some(run_id)
            }
        };
        let (first_run, second_run) = tokio::join!(dispatch(Uuid::new_v4()), dispatch(Uuid::new_v4()));
        assert_ne!(first_run.is_some(), second_run.is_some(), "exactly one executor prepares a run and claims the task");
        let run_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE agent_task_id = $1")
            .bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(run_count, 1, "the losing executor must not create another Agent Run");
        let task_status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1")
            .bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(task_status, "in_progress", "one executor owns the task claim");
        let state: String = sqlx::query_scalar("SELECT state FROM managed_job_intent WHERE id = $1")
            .bind(intent_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_ne!(state, "blocked", "a losing executor must not block the intent");
    }

    #[tokio::test]
    async fn retry_reservation_is_durable_idempotent_and_keeps_the_task_claimed() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        let first = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap();
        let second = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap();

        assert_eq!(first.decision, "retry_reserved");
        assert_eq!(second.decision, "retry_reserved");
        let first_retry = first.retry.unwrap();
        let second_retry = second.retry.unwrap();
        assert_eq!(first_retry.id, second_retry.id);
        assert_eq!(first_retry.child_run_id, second_retry.child_run_id);
        assert_eq!(first_retry.parent_run_id, parent_run_id);
        assert_eq!(first_retry.attempt, 2);

        // Materialize the reserved child as a failed Agent Run, as the real
        // controller does, then reserve its successor. The previous ledger
        // row must become terminal in the same DB transaction.
        let child_runs = PostgresAgentRunRepository::new(pool.clone());
        child_runs.create(NewAgentRun {
            id: first_retry.child_run_id,
            repo_id,
            system_id: None,
            spec_change_id: None,
            agent_task_id: Some(first_retry.task_id),
            repository_change_id: None,
            parent_run_id: Some(parent_run_id),
            subject: "controller".into(),
            token_kind: "agent".into(),
            harness: "managed".into(),
            provider: None,
            model_id: None,
            profile_id: Some(first_retry.profile_id.clone()),
            profile_version: Some(first_retry.profile_version as i32),
            deployment_id: None,
            deployment_catalog_entity_id: None,
            deployment_version: None,
            model_secret_store: None,
            model_secret_name: None,
            model_secret_version: None,
        }).await.unwrap();
        child_runs.transition(
            first_retry.child_run_id,
            "controller",
            AgentRunStatus::Failed,
            Some("second fixture failure"),
            Some("failed"),
            &AgentRunUsageReport::default(),
        ).await.unwrap();
        sqlx::query(
            "UPDATE managed_job_intent SET run_id = $2, attempt = 2, state = 'blocked' WHERE id = $1",
        ).bind(intent_id).bind(first_retry.child_run_id).execute(&pool).await.unwrap();
        sqlx::query(
            "UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1",
        ).bind(first_retry.id).execute(&pool).await.unwrap();

        let successor = reserve_retry_in_db(
            &pool, repo_id, intent_id, first_retry.child_run_id, 3, 0, None, false,
        ).await.unwrap();
        assert_eq!(successor.decision, "retry_reserved");
        assert_eq!(successor.retry.as_ref().unwrap().attempt, 3);
        let prior_state: String = sqlx::query_scalar(
            "SELECT state FROM managed_job_retry WHERE id = $1",
        ).bind(first_retry.id).fetch_one(&pool).await.unwrap();
        assert_eq!(prior_state, "finished");

        let row_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM managed_job_retry WHERE intent_id = $1",
        ).bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(row_count, 2);
        let task_status: String = sqlx::query_scalar(
            "SELECT status FROM agent_task WHERE id = $1",
        ).bind(first_retry.task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(task_status, "in_progress");
    }

    /// REQ-ACI-011: a chain stopped for clarification (`unclear_task`, `evidence_invalid`) reserves no
    /// next attempt, however many the profile still allows -- a person answers first.
    #[tokio::test]
    async fn a_run_stopped_for_clarification_reserves_no_attempt() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        sqlx::query("UPDATE agent_run SET outcome = 'needs_clarification' WHERE id = $1").bind(root_run).execute(&pool).await.unwrap();
        classify_root(&pool, root_run, "unclear_task").await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 2 };

        let result = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false).await.unwrap();

        assert_eq!((result.decision.as_str(), result.retry.is_none()), ("not_retryable", true));
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 0);
    }

    /// REQ-SEC-004: an attempt stopped before the model for one of the three reasons (`evidence_invalid` with the reason in its data) ends
    /// the chain: no next attempt is reserved however many the profile allows, and the reason stays on the run for the person who answers.
    #[tokio::test]
    async fn an_attempt_stopped_before_the_model_reserves_no_next_attempt_and_keeps_its_reason() {
        let pool = test_support::ephemeral_db_pool().await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 2 };
        for (reason, data) in [
            ("no_evidence_command_for_path", serde_json::json!({ "reason": "no_evidence_command_for_path", "paths": ["web/src/x.tsx"] })),
            ("program_not_allowed", serde_json::json!({ "reason": "program_not_allowed", "program": "npx", "command": ["npx", "vitest"] })),
            ("missing_stage_tool", serde_json::json!({ "reason": "missing_stage_tool", "stage": "write_test", "tool": "mcp__search_code" })),
        ] {
            let (repo_id, intent_id, root_run) = fixture(&pool).await;
            sqlx::query("UPDATE agent_run SET outcome = 'needs_clarification' WHERE id = $1").bind(root_run).execute(&pool).await.unwrap();
            PostgresAgentRunRepository::new(pool.clone()).record_failure(root_run, "controller", "evidence_invalid", &data).await.unwrap();

            let result = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false).await.unwrap();

            assert_eq!((result.decision.as_str(), result.retry.is_none()), ("not_retryable", true), "{reason}");
            let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
            assert_eq!(rows, 0, "{reason}");
            let kept: serde_json::Value = sqlx::query_scalar("SELECT data FROM agent_run_failure WHERE run_id = $1").bind(root_run).fetch_one(&pool).await.unwrap();
            assert_eq!(kept["reason"], reason, "{kept}");
        }
    }

    /// REQ-ACI-020: every retry of a chain reaches the controller with the process document the chain's
    /// intent was pinned to, however the catalog has moved since.
    #[tokio::test]
    async fn a_retry_carries_the_process_its_chain_was_pinned_to() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        let pinned = serde_json::json!({"id": "weak-model-cycle", "version": 1, "stages": [{"name": "locate", "kind": "platform"}, {"name": "edit", "kind": "model", "skills": ["edit-v1"]}]});
        sqlx::query("UPDATE managed_job_intent SET process = $2 WHERE id = $1").bind(intent_id).bind(&pinned).execute(&pool).await.unwrap();
        let reservation = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap();
        assert_eq!(reservation.decision, "retry_reserved");

        let due: Vec<RetryRow> = sqlx::query_as(LIST_DUE_RETRIES_SQL).fetch_all(&pool).await.unwrap();
        let retry = due.into_iter().find(|retry| retry.intent_id == intent_id).expect("the reserved retry is due");
        assert_eq!(retry.process.as_ref(), Some(&pinned), "the retry must carry the chain's pinned document");
    }

    async fn make_run_a_completed_noop(pool: &PgPool, run_id: Uuid) {
        let update = sqlx::query("UPDATE agent_run SET status = 'completed', outcome = 'verified_noop' WHERE id = $1").bind(run_id).execute(pool).await.unwrap();
        assert_eq!(update.rows_affected(), 1, "fixture run must represent the worker's persisted verified no-op");
    }

    /// REQ-ACI-022, the legitimate half: the platform found the task's declared check green on the base, so
    /// the no-op ends the chain -- no next attempt, no failure recorded against the run.
    #[tokio::test]
    async fn a_legitimate_verified_noop_ends_the_chain() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        make_run_a_completed_noop(&pool, parent_run_id).await;

        let reservation = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, true).await.unwrap();

        assert_eq!(reservation.decision, "not_retryable");
        assert!(reservation.retry.is_none());
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 0, "a legitimate no-op must not reserve a retry row");
        let failures: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_failure WHERE run_id = $1").bind(parent_run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(failures, 0, "a legitimate no-op is not a failure");
    }

    /// REQ-ACI-022, the other half: a `verified_noop` the platform cannot vouch for did nothing. It is the
    /// failure `no_edit`, and the chain goes on exactly as after `failed`.
    #[tokio::test]
    async fn a_verified_noop_without_platform_evidence_is_no_edit_and_the_chain_continues() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        make_run_a_completed_noop(&pool, parent_run_id).await;

        let reservation = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap();

        assert_eq!(reservation.decision, "retry_reserved");
        assert_eq!(reservation.retry.as_ref().map(|retry| retry.attempt), Some(2));
        let (class, data): (String, serde_json::Value) = sqlx::query_as("SELECT class, data FROM agent_run_failure WHERE run_id = $1").bind(parent_run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(class, "no_edit");
        assert_eq!(data["reclassified_from"], "verified_noop");
        let again = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap();
        assert_eq!((again.decision.as_str(), again.retry.map(|retry| retry.attempt)), ("retry_reserved", Some(2)), "a repeated call reserves nothing more");
    }

    /// REQ-ACI-011: a run that failed because its model provider could not answer (`provider_unavailable`)
    /// stays in the chain: the next attempt is reserved, counted in the profile's limit like any failure, and
    /// the class is stored (the database accepts it). Live stand 2026-10-01: such runs ended unclassified as
    /// `job_failed` and the chain stopped.
    #[tokio::test]
    async fn a_run_that_failed_for_its_provider_reserves_the_next_attempt() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)")
            .bind(parent_run_id).bind(serde_json::json!({"status": 429, "retry_after_seconds": null, "message": "free-models-per-day"}))
            .execute(&pool).await.expect("the database stores the class");

        let reservation = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap();

        assert_eq!(reservation.decision, "retry_reserved");
        assert_eq!(reservation.retry.as_ref().map(|retry| retry.attempt), Some(2));
        let last = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 1, 0, None, false).await.unwrap();
        assert_eq!(last.decision, "retry_reserved", "a repeated call keeps the reservation it made");
    }

    #[tokio::test]
    async fn provider_attempt_limit_stops_after_fifth_failure_without_spending_coding_attempts() {
        let pool = test_support::ephemeral_db_pool().await;
        let profile = unique_slug("test-profile");
        let (repo_id, intent_id, mut failed_run) = fixture_for_profile(&pool, &profile).await;
        pin_profile_provider_limit(&pool, repo_id, &profile, 1, Some(5)).await;
        sqlx::query("UPDATE catalog_entity SET current_version = 2 WHERE org_id = (SELECT org_id FROM repository WHERE id = $1) AND kind = 'profile' AND slug = $2")
            .bind(repo_id.as_uuid()).bind(&profile).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) SELECT id, 2, '{\"max_provider_attempts\":1}'::jsonb, 'test' FROM catalog_entity WHERE org_id = (SELECT org_id FROM repository WHERE id = $1) AND kind = 'profile' AND slug = $2")
            .bind(repo_id.as_uuid()).bind(&profile).execute(&pool).await.unwrap();
        classify_root(&pool, failed_run, "provider_unavailable").await;

        for count in 1..=5 {
            let reservation = reserve_retry_paused(&pool, repo_id, intent_id, failed_run, 1, 0, None, false, 1, 172_800).await.unwrap();
            if count == 5 {
                assert_eq!(reservation.decision, "exhausted");
                assert!(reservation.retry.is_none(), "fifth refusal creates no sixth Run or Job");
                break;
            }
            assert_eq!(reservation.decision, "retry_reserved");
            let retry = reservation.retry.unwrap();
            assert_eq!(retry.profile_attempt, 1, "provider wait does not spend coding max_attempts");
            fail_reserved_child(&pool, repo_id, intent_id, &retry, "provider_unavailable").await;
            failed_run = retry.child_run_id;
        }
        let retries: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(retries, 4);
    }

    #[tokio::test]
    async fn escalation_profile_with_lower_provider_limit_reserves_no_extra_run() {
        let pool = test_support::ephemeral_db_pool().await;
        let profile = unique_slug("test-profile");
        let escalation_profile = unique_slug("profile-b");
        let (repo_id, intent_id, root_run) = fixture_for_profile(&pool, &profile).await;
        pin_profile_provider_limit(&pool, repo_id, &profile, 1, Some(5)).await;
        pin_profile_provider_limit(&pool, repo_id, &escalation_profile, 7, Some(1)).await;
        classify_root(&pool, root_run, "provider_unavailable").await;
        let escalation = RetryEscalationProfile { profile_id: escalation_profile.clone(), profile_version: 7, max_attempts: 3 };

        let first = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 1, 1, Some(&escalation), false, 1, 2).await.unwrap().retry.unwrap();
        fail_reserved_child(&pool, repo_id, intent_id, &first, "provider_unavailable").await;
        sqlx::query("UPDATE managed_job_retry SET not_before = created_at + interval '3 seconds' WHERE id = $1").bind(first.id).execute(&pool).await.unwrap();

        let exhausted = reserve_retry_paused(&pool, repo_id, intent_id, first.child_run_id, 1, 1, Some(&escalation), false, 1, 2).await.unwrap();
        assert_eq!(exhausted.decision, "exhausted", "the candidate profile's lower pinned limit applies before Job creation");
        assert!(exhausted.retry.is_none());
        let retries: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(retries, 1);
    }

    #[tokio::test]
    async fn deployment_budget_refusal_does_not_spend_provider_attempt_limit() {
        let pool = test_support::ephemeral_db_pool().await;
        let profile = unique_slug("test-profile");
        let (repo_id, intent_id, root_run) = fixture_for_profile(&pool, &profile).await;
        pin_profile_provider_limit(&pool, repo_id, &profile, 1, Some(1)).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)")
            .bind(root_run).bind(serde_json::json!({"limit_source": "deployment_budget", "retry_after_seconds": 60}))
            .execute(&pool).await.unwrap();

        let reservation = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 1, 0, None, false, 1, 172_800).await.unwrap();

        assert_eq!(reservation.decision, "retry_reserved");
        assert_eq!(reservation.retry.as_ref().map(|retry| retry.profile_attempt), Some(1));
    }

    /// plw 4.48 (REQ-PLW-017): a refusal of an open breaker is not a call to the model: it spends neither the provider attempt limit of
    /// the profile nor an attempt of the chain, as the budget refusal does not.
    #[tokio::test]
    async fn an_open_breaker_refusal_does_not_spend_provider_attempt_limit() {
        let pool = test_support::ephemeral_db_pool().await;
        let profile = unique_slug("test-profile");
        let (repo_id, intent_id, root_run) = fixture_for_profile(&pool, &profile).await;
        pin_profile_provider_limit(&pool, repo_id, &profile, 1, Some(1)).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)")
            .bind(root_run).bind(serde_json::json!({"limit_source": "circuit_breaker", "retry_after_seconds": 60}))
            .execute(&pool).await.unwrap();

        let reservation = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 1, 0, None, false, 1, 172_800).await.unwrap();

        assert_eq!(reservation.decision, "retry_reserved");
        assert_eq!(reservation.retry.as_ref().map(|retry| retry.profile_attempt), Some(1));
    }

    /// REQ-ACI-011: the retry after a provider failure waits -- the provider's own reset time when the failure
    /// carries one, else the profile's delay, never past the cap of 48 hours -- and the controller's due list leaves it out
    /// until then; any other failure is due at once. The retry row says why it waits.
    #[tokio::test]
    async fn the_retry_after_a_provider_failure_waits_and_any_other_failure_does_not() {
        let pool = test_support::ephemeral_db_pool().await;
        let seconds_until = |retry_id: Uuid| {
            let pool = pool.clone();
            async move { sqlx::query_scalar::<_, Option<f64>>("SELECT EXTRACT(EPOCH FROM (not_before - now()))::float8 FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap() }
        };
        let due = |intent_id: Uuid| {
            let pool = pool.clone();
            async move { sqlx::query_as::<_, RetryRow>(LIST_DUE_RETRIES_SQL).fetch_all(&pool).await.unwrap().into_iter().any(|retry| retry.intent_id == intent_id) }
        };
        // (failure data, the profile's delay, the wait expected in seconds)
        for (data, profile_delay, expected) in [
            (serde_json::json!({"status": 429, "retry_after_seconds": null}), 300u32, Some(300.0)),
            (serde_json::json!({"status": 429, "retry_after_seconds": 120}), 300, Some(120.0)),
            (serde_json::json!({"status": 429, "retry_after_seconds": 86_400}), 300, Some(86_400.0)),
            (serde_json::json!({"status": 429, "retry_after_seconds": 400_000}), 300, Some(172_800.0)),
        ] {
            let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
            sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)").bind(parent_run_id).bind(&data).execute(&pool).await.unwrap();

            let reservation = reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, profile_delay, 172_800).await.unwrap();

            let retry = reservation.retry.expect("a retry is reserved");
            let waited = seconds_until(retry.id).await.expect("the retry has a not_before");
            assert!((waited - expected.unwrap()).abs() < 5.0, "{data}: waits {waited} s, expected {expected:?}");
            assert!(!due(intent_id).await, "{data}: the due list leaves a waiting retry out");
            let facts = metadata::agent_task_event::list(&pool, retry.task_id, 0, 500).await.unwrap();
            let fact = facts.iter().find(|event| event.data["code"] == "provider_limit").expect("the committed 429 wait has a durable diagnostic");
            assert_eq!(fact.data["retry_id"], serde_json::json!(retry.id));
            assert_eq!(fact.data["stage"], "provider_limit");
            assert!(fact.data["retry_at"].as_str().is_some());
            assert!(fact.run_id.is_none(), "a planned retry is not a created run");
            assert!(retry.last_error.as_deref().is_some_and(|text| text.contains("provider") && text.contains("starts at")), "{:?}", retry.last_error);
            sqlx::query("UPDATE managed_job_retry SET not_before = now() - interval '1 second' WHERE id = $1").bind(retry.id).execute(&pool).await.unwrap();
            assert!(due(intent_id).await, "{data}: once the pause is over the retry is due");
        }
        // Any other failure: no pause.
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'test_failed', '{}'::jsonb)").bind(parent_run_id).execute(&pool).await.unwrap();
        let reservation = reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, 300, 172_800).await.unwrap();
        assert_eq!(seconds_until(reservation.retry.unwrap().id).await, None);
        assert!(due(intent_id).await, "a failure of the attempt's own work is retried at once");
    }

    /// REQ-ACI-028 (task 4.1): a failure that named its reset pauses the intent's deployment until then; a later reset
    /// extends the pause, an earlier one never shortens it, and a failure that named no reset pauses nothing.
    #[tokio::test]
    async fn a_named_reset_pauses_the_deployment_and_only_a_later_one_extends_the_pause() {
        let pool = test_support::ephemeral_db_pool().await;
        let deployment = Uuid::new_v4();
        let pause_left = |pool: PgPool| async move {
            sqlx::query_as::<_, (f64, String)>("SELECT EXTRACT(EPOCH FROM (paused_until - now()))::float8, limit_source FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1")
                .bind(deployment).fetch_optional(&pool).await.unwrap()
        };
        // (failure data, the limit's seconds): the first failure sets the pause, the others only move it.
        let steps = [
            (serde_json::json!({"status": 429, "retry_after_seconds": 90, "limit_source": "provider_header"}), 90.0, "provider_header"),
            (serde_json::json!({"status": 429, "retry_after_seconds": 30, "limit_source": "provider_body"}), 90.0, "provider_header"),
            (serde_json::json!({"status": 429, "retry_after_seconds": 600, "limit_source": "provider_body"}), 600.0, "provider_body"),
            // No reset named: the profile's own delay (9 000 s here, longer than the pause) must still not pause the deployment.
            (serde_json::json!({"status": 429, "retry_after_seconds": null, "limit_source": "unknown"}), 600.0, "provider_body"),
        ];
        for (index, (data, expected, source)) in steps.into_iter().enumerate() {
            let profile_delay = if index == 3 { 9_000 } else { 300 };
            let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
            sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = $2 WHERE id = $1").bind(intent_id).bind(deployment).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)").bind(parent_run_id).bind(&data).execute(&pool).await.unwrap();

            reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, profile_delay, 172_800).await.unwrap();

            let (left, recorded) = pause_left(pool.clone()).await.expect("the pause is recorded after the first named reset");
            assert!((left - expected).abs() < 5.0, "step {index}: {left} s left, expected {expected}");
            assert_eq!(recorded, source, "step {index}");
        }
    }

    /// REQ-ACI-026 / ACI 5.1: a refused admission with the budget's `retry_at` is a provider failure whose named reset is
    /// the budget's own time, and it pauses the intent's deployment until then, with the source `deployment_budget`.
    #[tokio::test]
    async fn a_budget_refusal_pauses_the_deployment_until_the_budgets_retry_time() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        let deployment = Uuid::new_v4();
        sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = $2 WHERE id = $1").bind(intent_id).bind(deployment).execute(&pool).await.unwrap();
        // What the worker reports for a refusal whose retry_at is two minutes away.
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)")
            .bind(parent_run_id)
            .bind(serde_json::json!({"status": 429, "retry_after_seconds": 120, "retry_at": "2030-01-01T00:00:00Z", "limit_source": "deployment_budget"}))
            .execute(&pool).await.unwrap();

        reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, 300, 172_800).await.unwrap();

        let (left, source): (f64, String) = sqlx::query_as("SELECT EXTRACT(EPOCH FROM (paused_until - now()))::float8, limit_source FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_one(&pool).await.unwrap();
        assert!((left - 120.0).abs() < 5.0, "paused until the budget's retry time: {left} s");
        assert_eq!(source, "deployment_budget");
    }

    /// REQ-ACI-028 (task 4.1): a retry whose intent's deployment is paused is not due, even when its own wait is over;
    /// it becomes due once the pause is over.
    #[tokio::test]
    async fn a_retry_waits_while_its_intents_deployment_is_paused() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        let deployment = Uuid::new_v4();
        sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = $2 WHERE id = $1").bind(intent_id).bind(deployment).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source) VALUES ($1, now() + interval '10 minutes', 'provider_header')")
            .bind(deployment).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'test_failed', '{}'::jsonb)").bind(parent_run_id).execute(&pool).await.unwrap();
        let retry = reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, 300, 172_800).await.unwrap().retry.expect("a retry is reserved");
        let due = |pool: PgPool| async move { sqlx::query_as::<_, RetryRow>(LIST_DUE_RETRIES_SQL).fetch_all(&pool).await.unwrap().into_iter().any(|row| row.id == retry.id) };
        assert!(!due(pool.clone()).await, "the deployment is paused: the retry is not due");

        sqlx::query("UPDATE model_deployment_pause SET paused_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(&pool).await.unwrap();
        assert!(due(pool.clone()).await, "the pause is over: the retry is due");
    }

    /// A wait for the provider's limit is not a try of the profile: the retry stays on the same profile attempt and
    /// does not escalate, so a limit that lasts does not spend the chain. The pause doubles while the provider says
    /// nothing, and the waits add up to the profile's limit (REQ-ACI-025): the last wait is what the limit has left,
    /// and once it is spent the chain goes on to escalation or ends, saying why.
    #[tokio::test]
    async fn a_wait_for_the_provider_is_not_a_try_of_the_profile_and_the_limit_wait_ends_the_chain() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 3 };
        let seconds_until = |retry_id: Uuid| { let pool = pool.clone(); async move { sqlx::query_scalar::<_, Option<f64>>("SELECT EXTRACT(EPOCH FROM (not_before - now()))::float8 FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap().unwrap() } };
        classify_root(&pool, root_run, "provider_unavailable").await;

        // Ten doubling pauses are 300 + 600 + ... + 153 600 s; the limit of 172 800 s leaves 19 500 s for the tenth.
        let mut failed_run = root_run;
        let mut pauses = Vec::new();
        for wait in 1..=10 {
            let reservation = reserve_retry_paused(&pool, repo_id, intent_id, failed_run, 1, 1, Some(&escalation), false, 300, 172_800).await.unwrap();
            assert_eq!(reservation.decision, "retry_reserved", "wait {wait}: allowed while the limit has time left");
            let retry = reservation.retry.unwrap();
            assert_eq!((retry.profile_id.as_str(), retry.profile_attempt, retry.escalation_level), ("test-profile", 1, 0), "wait {wait}: still the first try of the same profile");
            pauses.push(seconds_until(retry.id).await.round() as i64);
            fail_reserved_child(&pool, repo_id, intent_id, &retry, "provider_unavailable").await;
            failed_run = retry.child_run_id;
        }
        assert_eq!(&pauses[..4], &[300, 600, 1_200, 2_400], "with no word from the provider the pause doubles: {pauses:?}");
        assert_eq!(pauses[9], 19_500, "the last wait is what the limit has left: {pauses:?}");
        assert_eq!(pauses.iter().sum::<i64>(), 172_800, "the waits add up to the profile's limit");

        // The limit is spent: the chain goes on to escalation, as an exhausted profile does.
        let spent = reserve_retry_paused(&pool, repo_id, intent_id, failed_run, 1, 1, Some(&escalation), false, 300, 172_800).await.unwrap();
        assert_eq!(spent.retry.as_ref().map(|retry| retry.profile_id.as_str()), Some("profile-b"), "escalation once the limit is spent");
        let spent_retry = spent.retry.unwrap();
        fail_reserved_child(&pool, repo_id, intent_id, &spent_retry, "provider_unavailable").await;

        // Without an escalation the chain ends, and says why.
        let result = reserve_retry_paused(&pool, repo_id, intent_id, spent_retry.child_run_id, 1, 1, None, false, 300, 172_800).await.unwrap();
        assert_eq!(result.decision, "exhausted");
        let last_error: Option<String> = sqlx::query_scalar("SELECT last_error FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert!(last_error.as_deref().is_some_and(|text| text.contains("model limit wait is spent")), "{last_error:?}");
    }

    /// A model limit of zero is no wait at all: the provider's failure spends a try of the profile, as it did before
    /// the wait existed, and no pause is set.
    #[tokio::test]
    async fn a_zero_model_limit_spends_a_try_of_the_profile_instead_of_waiting() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        classify_root(&pool, root_run, "provider_unavailable").await;

        let reservation = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 3, 0, None, false, 300, 0).await.unwrap();

        let retry = reservation.retry.expect("a retry is reserved");
        assert_eq!(retry.profile_attempt, 2, "the try is spent");
        let waits: Option<f64> = sqlx::query_scalar("SELECT EXTRACT(EPOCH FROM (not_before - now()))::float8 FROM managed_job_retry WHERE id = $1").bind(retry.id).fetch_one(&pool).await.unwrap();
        assert_eq!(waits, None, "no pause at a zero limit");
    }

    /// REQ-ACI-025: the repository's `max_model_limit_wait_hours` takes effect when it is smaller than the profile's,
    /// and does not raise the profile's when it is larger: the chain waits the smaller one in all.
    #[tokio::test]
    async fn the_repository_limit_is_the_smaller_of_the_two() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)")
            .bind(root_run).bind(serde_json::json!({"status": 429, "retry_after_seconds": null, "repository_wait_limit_seconds": 600}))
            .execute(&pool).await.unwrap();

        let first = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 3, 0, None, false, 300, 172_800).await.unwrap();
        let first = first.retry.unwrap();
        fail_reserved_child(&pool, repo_id, intent_id, &first, "provider_unavailable").await;
        // The worker sends its repository's limit with every provider failure, the next attempt's included.
        sqlx::query("UPDATE agent_run_failure SET data = data || '{\"repository_wait_limit_seconds\": 600}'::jsonb WHERE run_id = $1").bind(first.child_run_id).execute(&pool).await.unwrap();
        // 300 s spent of the 600 s the repository allows: the next wait is what is left, not the doubled 600.
        let second = reserve_retry_paused(&pool, repo_id, intent_id, first.child_run_id, 3, 0, None, false, 300, 172_800).await.unwrap();
        let second = second.retry.unwrap();
        let waited: Option<f64> = sqlx::query_scalar("SELECT EXTRACT(EPOCH FROM (not_before - created_at))::float8 FROM managed_job_retry WHERE id = $1").bind(second.id).fetch_one(&pool).await.unwrap();
        assert_eq!(waited.map(|seconds| seconds.round() as i64), Some(300));
        fail_reserved_child(&pool, repo_id, intent_id, &second, "provider_unavailable").await;
        sqlx::query("UPDATE agent_run_failure SET data = data || '{\"repository_wait_limit_seconds\": 600}'::jsonb WHERE run_id = $1").bind(second.child_run_id).execute(&pool).await.unwrap();
        let spent = reserve_retry_paused(&pool, repo_id, intent_id, second.child_run_id, 3, 0, None, false, 300, 172_800).await.unwrap();
        assert_eq!(spent.decision, "exhausted", "the repository's 600 s are spent");
    }

    /// A failure of the attempt's own work between two provider failures starts the count of waits again.
    #[tokio::test]
    async fn the_count_of_waits_for_the_provider_restarts_after_a_failure_of_the_attempts_own_work() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        let seconds_until = |retry_id: Uuid| { let pool = pool.clone(); async move { sqlx::query_scalar::<_, Option<f64>>("SELECT EXTRACT(EPOCH FROM (not_before - now()))::float8 FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap() } };
        let mut failed_run = root_run;
        let mut paused = Vec::new();
        for class in ["provider_unavailable", "provider_unavailable", "test_failed", "provider_unavailable"] {
            if failed_run == root_run { classify_root(&pool, root_run, class).await; }
            let retry = reserve_retry_paused(&pool, repo_id, intent_id, failed_run, 9, 0, None, false, 300, 172_800).await.unwrap().retry.unwrap();
            paused.push(seconds_until(retry.id).await.map(|seconds| seconds.round() as i64));
            let next_class = match paused.len() { 1 => "provider_unavailable", 2 => "test_failed", _ => "provider_unavailable" };
            fail_reserved_child(&pool, repo_id, intent_id, &retry, next_class).await;
            failed_run = retry.child_run_id;
        }
        assert_eq!(paused, vec![Some(300), Some(600), None, Some(300)], "wait, wait, no wait after the attempt's own failure, and the count of the next wait starts at one");
    }

    /// Two controller replicas reconcile the same retry; the loser of the race to create the run reports `blocked`
    /// from the state it saw (`reserved`) after the winner has moved the retry to `job_created`. The report changes
    /// nothing -- otherwise the retry leaves the due list and the chain stalls (live stand 2026-10-01) -- while the
    /// winner's own updates, and a report from the state the retry really is in, still apply.
    #[tokio::test]
    async fn a_report_from_a_state_the_retry_has_left_does_not_overwrite_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        let retry = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false).await.unwrap().retry.expect("a retry");
        let set = |state: &'static str, message: Option<&'static str>, expected: Option<&'static str>| {
            let pool = pool.clone();
            async move {
                let mut tx = pool.begin().await.unwrap();
                let row = set_retry_state(&mut tx, repo_id, retry.id, state, message, expected).await.unwrap().expect("the retry exists");
                tx.commit().await.unwrap();
                row
            }
        };

        assert_eq!(set("run_created", None, None).await.state, "run_created", "the winner reports without a condition");
        assert_eq!(set("job_created", None, None).await.state, "job_created");
        let loser = set("blocked", Some("platform Agent Run creation returned HTTP 400 Bad Request"), Some("reserved")).await;
        assert_eq!(loser.state, "job_created", "the loser's report from `reserved` does not overwrite the winner's state");
        assert_eq!(loser.last_error, None, "nor its message");
        assert_eq!(set("run_created", Some("again"), Some("reserved")).await.state, "job_created");
        // A report from the state the retry really is in applies, and so does an unconditional one.
        assert_eq!(set("job_created", Some("waiting for the Job"), Some("job_created")).await.last_error.as_deref(), Some("waiting for the Job"));
        assert_eq!(set("blocked", Some("the run ended without a continuation"), None).await.state, "blocked", "the winner's own unconditional report");
        // Nothing to find: no row, not a no-op.
        let mut tx = pool.begin().await.unwrap();
        assert!(set_retry_state(&mut tx, repo_id, Uuid::new_v4(), "blocked", None, None).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn exhausted_retry_chain_blocks_the_intent_without_reopening_the_task() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        let result = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 1, 0, None, false).await.unwrap();
        assert_eq!(result.decision, "exhausted");
        assert!(result.retry.is_none());
        let (intent_state, task_status): (String, String) = sqlx::query_as(
            "SELECT intent.state, task.status
               FROM managed_job_intent intent JOIN agent_task task ON task.id = intent.task_id
              WHERE intent.id = $1",
        ).bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(intent_state, "blocked");
        assert_eq!(task_status, "in_progress");
    }

    #[tokio::test]
    async fn retry_chain_uses_profile_local_attempts_then_escalates_once_and_terminates() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, mut parent_run_id) = fixture(&pool).await;
        let runs = PostgresAgentRunRepository::new(pool.clone());
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 2 };
        let expected = [("test-profile", 2, 0), ("profile-b", 1, 1), ("profile-b", 2, 1)];
        let mut parent_id = parent_run_id;
        for (idx, (profile_id, profile_attempt, level)) in expected.into_iter().enumerate() {
            let reserved = reserve_retry_in_db(&pool, repo_id, intent_id, parent_id, 2, 1, Some(&escalation), false).await.unwrap();
            assert_eq!(reserved.decision, "retry_reserved");
            let retry = reserved.retry.unwrap();
            assert_eq!(retry.profile_id, profile_id);
            assert_eq!(retry.profile_attempt, profile_attempt);
            assert_eq!(retry.escalation_level, level);
            assert_eq!(retry.root_profile_id, "test-profile");
            assert_eq!(retry.root_profile_version, 1);
            runs.create(NewAgentRun {
                id: retry.child_run_id, repo_id, system_id: None, spec_change_id: None,
                agent_task_id: Some(retry.task_id), repository_change_id: None, parent_run_id: Some(parent_id),
                subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
                provider: None, model_id: None, profile_id: Some(retry.profile_id.clone()),
                profile_version: Some(retry.profile_version as i32), deployment_id: None, deployment_catalog_entity_id: None,
                deployment_version: None, model_secret_store: None, model_secret_name: None,
                model_secret_version: None,
            }).await.unwrap();
            runs.transition(retry.child_run_id, "controller", AgentRunStatus::Failed,
                Some("chain fixture failure"), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
            sqlx::query("UPDATE managed_job_intent SET run_id = $2, attempt = $3, state = 'blocked' WHERE id = $1")
                .bind(intent_id).bind(retry.child_run_id).bind(retry.attempt).execute(&pool).await.unwrap();
            sqlx::query("UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1")
                .bind(retry.id).execute(&pool).await.unwrap();
            parent_id = retry.child_run_id;
            parent_run_id = parent_id;
            assert_eq!(idx as i32 + 2, retry.attempt);
        }
        let terminal = reserve_retry_in_db(&pool, repo_id, intent_id, parent_run_id, 2, 1, Some(&escalation), false).await.unwrap();
        assert_eq!(terminal.decision, "exhausted");
        assert!(terminal.retry.is_none());
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1")
            .bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 3);
        let (state, task_status): (String, String) = sqlx::query_as(
            "SELECT intent.state, task.status FROM managed_job_intent intent JOIN agent_task task ON task.id = intent.task_id WHERE intent.id = $1"
        ).bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "blocked");
        assert_eq!(task_status, "in_progress");
    }

    /// Materializes a reserved child as a failed run of the given class, as the controller and the
    /// worker do, and makes it the intent's latest run.
    async fn fail_reserved_child(pool: &PgPool, repo_id: RepoId, intent_id: Uuid, retry: &ManagedJobRetryResponse, class: &str) {
        fail_reserved_child_with_data(pool, repo_id, intent_id, retry, class, &serde_json::json!({})).await;
    }

    /// The same shape as [`fail_reserved_child`] with the failure's own data -- the honest
    /// record the reservation reads, e.g. the exhausted model-round budget (REQ-MAR-016).
    async fn fail_reserved_child_with_data(pool: &PgPool, repo_id: RepoId, intent_id: Uuid, retry: &ManagedJobRetryResponse, class: &str, data: &serde_json::Value) {
        let runs = PostgresAgentRunRepository::new(pool.clone());
        runs.create(NewAgentRun {
            id: retry.child_run_id, repo_id, system_id: None, spec_change_id: None,
            agent_task_id: Some(retry.task_id), repository_change_id: None, parent_run_id: Some(retry.parent_run_id),
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: None, profile_id: Some(retry.profile_id.clone()),
            profile_version: Some(retry.profile_version as i32), deployment_id: None, deployment_catalog_entity_id: None,
            deployment_version: None, model_secret_store: None, model_secret_name: None,
            model_secret_version: None,
        }).await.unwrap();
        runs.transition(retry.child_run_id, "controller", AgentRunStatus::Failed,
            Some(&format!("{class}: fixture")), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
        runs.record_failure(retry.child_run_id, "controller", class, data).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET run_id = $2, attempt = $3, state = 'blocked' WHERE id = $1")
            .bind(intent_id).bind(retry.child_run_id).bind(retry.attempt).execute(pool).await.unwrap();
        sqlx::query("UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1").bind(retry.id).execute(pool).await.unwrap();
    }

    async fn classify_root(pool: &PgPool, run_id: Uuid, class: &str) {
        PostgresAgentRunRepository::new(pool.clone()).record_failure(run_id, "controller", class, &serde_json::json!({})).await.unwrap();
    }

    /// REQ-PLW-020: a request larger than the whole token limit of its deployment is built again by every attempt, so the chain
    /// stops at once -- no try, no escalation -- and the intent says by how much the request is too large.
    #[tokio::test]
    async fn a_request_larger_than_the_whole_deployment_limit_stops_the_chain_without_a_retry() {
        let pool = test_support::ephemeral_db_pool().await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 3 };
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        PostgresAgentRunRepository::new(pool.clone()).record_failure(root_run, "controller", "request_too_large", &serde_json::json!({ "needed_tokens": 16364, "token_limit": 1800 })).await.unwrap();
        let stopped = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false, 1, 172_800).await.unwrap();
        assert_eq!(stopped.decision, "exhausted");
        assert!(stopped.retry.is_none(), "no attempt is reserved for a request that no window admits");
        let (state, last_error): (String, Option<String>) = sqlx::query_as("SELECT state, last_error FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "blocked");
        let last_error = last_error.unwrap_or_default();
        assert!(last_error.contains("16364") && last_error.contains("1800"), "the intent names both numbers: {last_error}");
        let retries: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(retries, 0);

        // The same chain with an ordinary failure still retries, so the stop above is the class and not the fixture.
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        classify_root(&pool, root_run, "test_failed").await;
        let retried = reserve_retry_paused(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false, 1, 172_800).await.unwrap();
        assert_eq!(retried.decision, "retry_reserved");
    }

    /// REQ-ACI-017 / ACI27: two refused plans in a row on the first profile are the weak model's
    /// signal -- the chain skips the rest of that profile and goes to escalation, starting it fresh.
    #[tokio::test]
    async fn two_plan_invalid_in_a_row_on_a_profile_with_escalation_escalate() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        classify_root(&pool, root_run, "plan_invalid").await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 3 };

        let second = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false).await.unwrap();
        let second = second.retry.expect("one refused plan is not yet two in a row");
        assert_eq!((second.profile_id.as_str(), second.profile_attempt), ("test-profile", 2));
        fail_reserved_child(&pool, repo_id, intent_id, &second, "plan_invalid").await;

        let next = reserve_retry_in_db(&pool, repo_id, intent_id, second.child_run_id, 3, 1, Some(&escalation), false).await.unwrap();
        assert_eq!(next.decision, "retry_reserved");
        let next = next.retry.unwrap();
        assert_eq!((next.profile_id.as_str(), next.profile_attempt, next.escalation_level), ("profile-b", 1, 1), "the third attempt of the weak profile is not spent");
    }

    /// REQ-MAR-016: an attempt that spent its whole model-round budget without a terminal result
    /// does not spend the weak profile's remaining attempts on the same too-small budget -- the chain
    /// escalates at once, once, to the profile the controller offered. The reservation says honestly
    /// why the attempt stopped, and the child continues the chain (parent_run_id) so its best
    /// checkpoint is the whole chain's (REQ-ACI-014's lineage walk through the retry ledger).
    #[tokio::test]
    async fn a_rounds_budget_exhausted_attempt_escalates_once_instead_of_spending_the_profiles_attempts() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        let spent_rounds = serde_json::json!({
            "reason": "the pinned profile model-round budget is exhausted", "budget": "rounds",
            "spent": 32, "limit": 32, "remaining": 0,
            "next_action": "revise the task or its pinned limits; this retry chain will not repeat the exhausted budget"
        });
        PostgresAgentRunRepository::new(pool.clone()).record_failure(root_run, "controller", "stuck", &spent_rounds).await.unwrap();
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 3 };

        let next = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false).await.unwrap();

        assert_eq!(next.decision, "retry_reserved", "the exhausted rounds budget escalates immediately");
        let next = next.retry.unwrap();
        assert_eq!((next.profile_id.as_str(), next.profile_attempt, next.escalation_level), ("profile-b", 1, 1),
            "the weak profile's second and third attempts are not spent on the budget that just proved too small");
        assert_eq!(next.parent_run_id, root_run, "the escalated attempt continues the chain, so its worker finds the chain's best checkpoint");
        assert!(next.last_error.as_deref().unwrap_or_default().contains("model-round budget"), "the reservation keeps the honest reason: {}", next.last_error.unwrap_or_default());
    }

    /// REQ-MAR-016: the second rounds exhaustion -- on the escalated profile, with the one escalation
    /// already spent -- ends the chain with the reason kept, instead of burning the escalated profile's
    /// remaining attempts on its own exhausted budget.
    #[tokio::test]
    async fn a_second_rounds_budget_exhaustion_ends_the_chain_with_the_reason() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        let spent_rounds = serde_json::json!({
            "reason": "the pinned profile model-round budget is exhausted", "budget": "rounds",
            "spent": 32, "limit": 32, "remaining": 0
        });
        PostgresAgentRunRepository::new(pool.clone()).record_failure(root_run, "controller", "stuck", &spent_rounds).await.unwrap();
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 3 };

        let first = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false).await.unwrap();
        let first = first.retry.expect("the first exhaustion escalates once");
        fail_reserved_child_with_data(&pool, repo_id, intent_id, &first, "stuck", &spent_rounds).await;

        let second = reserve_retry_in_db(&pool, repo_id, intent_id, first.child_run_id, 3, 1, Some(&escalation), false).await.unwrap();

        assert_eq!(second.decision, "exhausted", "the one escalation is spent: the chain ends, it does not repeat an exhausted budget");
        assert!(second.retry.is_none());
        let intent_error: String = sqlx::query_scalar("SELECT last_error FROM managed_job_intent WHERE id = $1")
            .bind(intent_id).fetch_one(&pool).await.unwrap();
        assert!(intent_error.contains("model-round budget"), "the chain's end says the honest reason: {intent_error}");
    }

    /// REQ-MAR-016: a chain with no escalation configured ends at the first rounds exhaustion for the
    /// same reason -- retrying the same profile on the budget that just ran out is repeating the
    /// exhausted budget, which even the attempt's own failure data promises the chain will not do.
    #[tokio::test]
    async fn a_rounds_budget_exhaustion_without_an_escalation_ends_the_chain_at_once() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        let spent_rounds = serde_json::json!({
            "reason": "the pinned profile model-round budget is exhausted", "budget": "rounds",
            "spent": 32, "limit": 32, "remaining": 0
        });
        PostgresAgentRunRepository::new(pool.clone()).record_failure(root_run, "controller", "stuck", &spent_rounds).await.unwrap();

        let next = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 0, None, false).await.unwrap();

        assert_eq!(next.decision, "exhausted", "no stronger profile to escalate to: the budget, not the attempts, stopped the chain");
        assert!(next.retry.is_none(), "the weak profile's own attempts are not spent on its exhausted budget");
        let intent_error: String = sqlx::query_scalar("SELECT last_error FROM managed_job_intent WHERE id = $1")
            .bind(intent_id).fetch_one(&pool).await.unwrap();
        assert!(intent_error.contains("model-round budget"), "the chain's end says the honest reason: {intent_error}");
    }

    /// On the last profile the same two refusals stop the chain: an outcome other than `exhausted`,
    /// the task blocked for decomposition, the request in the stopping run's summary.
    #[tokio::test]
    async fn two_plan_invalid_in_a_row_on_the_last_profile_stop_the_chain_for_decomposition() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        classify_root(&pool, root_run, "plan_invalid").await;
        let second = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 0, None, false).await.unwrap().retry.unwrap();
        fail_reserved_child(&pool, repo_id, intent_id, &second, "plan_invalid").await;

        let stop = reserve_retry_in_db(&pool, repo_id, intent_id, second.child_run_id, 3, 0, None, false).await.unwrap();
        assert_eq!(stop.decision, "needs_decomposition");
        assert!(stop.retry.is_none());
        let (task_status, reason, claimed_by): (String, Option<String>, Option<String>) =
            sqlx::query_as("SELECT status, blocked_reason, claimed_by FROM agent_task WHERE id = $1").bind(second.task_id).fetch_one(&pool).await.unwrap();
        assert_eq!((task_status.as_str(), reason.as_deref(), claimed_by), ("blocked", Some("decomposition"), None));
        let (outcome, summary): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT outcome, summary FROM agent_run WHERE id = $1").bind(second.child_run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(outcome.as_deref(), Some("needs_decomposition"));
        let summary = summary.unwrap();
        assert!(summary.contains(&root_run.to_string()) && summary.contains(&second.child_run_id.to_string()), "{summary}");
        let intent_state: String = sqlx::query_scalar("SELECT state FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(intent_state, "blocked");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 1, "the remaining attempt of the profile is not reserved");

        let again = reserve_retry_in_db(&pool, repo_id, intent_id, second.child_run_id, 3, 0, None, false).await.unwrap();
        assert_eq!((again.decision.as_str(), again.retry.is_none()), ("needs_decomposition", true), "a repeated call is the same decision");
    }

    /// The last refusal of one profile and the first of the next are not in a row: the stronger
    /// model gets its attempts.
    #[tokio::test]
    async fn plan_invalid_on_two_profiles_is_not_in_a_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        classify_root(&pool, root_run, "plan_invalid").await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 2 };
        let first_of_b = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 1, 1, Some(&escalation), false).await.unwrap().retry.unwrap();
        assert_eq!((first_of_b.profile_id.as_str(), first_of_b.profile_attempt), ("profile-b", 1));
        fail_reserved_child(&pool, repo_id, intent_id, &first_of_b, "plan_invalid").await;

        let next = reserve_retry_in_db(&pool, repo_id, intent_id, first_of_b.child_run_id, 2, 1, Some(&escalation), false).await.unwrap();
        assert_eq!(next.decision, "retry_reserved");
        let next = next.retry.unwrap();
        assert_eq!((next.profile_id.as_str(), next.profile_attempt), ("profile-b", 2));
    }

    /// A run that the worker already stopped for decomposition reserves nothing.
    #[tokio::test]
    async fn a_run_stopped_for_decomposition_reserves_no_attempt() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        sqlx::query("UPDATE agent_run SET outcome = 'needs_decomposition' WHERE id = $1").bind(root_run).execute(&pool).await.unwrap();
        classify_root(&pool, root_run, "task_too_large").await;
        let escalation = RetryEscalationProfile { profile_id: "profile-b".into(), profile_version: 7, max_attempts: 2 };

        let result = reserve_retry_in_db(&pool, repo_id, intent_id, root_run, 3, 1, Some(&escalation), false).await.unwrap();
        assert_eq!((result.decision.as_str(), result.retry.is_none()), ("needs_decomposition", true));
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 0);
    }

    /// The retry a provider limit left waiting, with its deployment paused until the same time.
    async fn waiting_retry_fixture(pool: &PgPool) -> (RepoId, Uuid, Uuid, Uuid) {
        let (repo_id, intent_id, parent_run_id) = fixture(pool).await;
        let deployment = Uuid::new_v4();
        sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = $2 WHERE id = $1").bind(intent_id).bind(deployment).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'provider_unavailable', $2)")
            .bind(parent_run_id)
            .bind(serde_json::json!({"status": 429, "retry_after_seconds": 600, "limit_source": "provider_header"}))
            .execute(pool).await.unwrap();
        let retry = reserve_retry_paused(pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, 300, 172_800).await.unwrap().retry.expect("a retry is reserved");
        let task_id: Uuid = sqlx::query_scalar("SELECT task_id FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(pool).await.unwrap();
        (repo_id, task_id, retry.id, deployment)
    }

    async fn retry_due(pool: &PgPool, retry_id: Uuid) -> bool {
        sqlx::query_as::<_, RetryRow>(LIST_DUE_RETRIES_SQL).fetch_all(pool).await.unwrap().into_iter().any(|row| row.id == retry_id)
    }

    /// REQ-ACI-029 (task 4.2): cancelling the task moves its waiting retry to `cancelled` in the same transaction, so the
    /// due list does not return it even once the wait is over.
    #[tokio::test]
    async fn cancelling_the_task_cancels_its_waiting_retry_and_the_due_list_does_not_return_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let (_repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        sqlx::query("UPDATE managed_job_retry SET not_before = now() - interval '1 second' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE model_deployment_pause SET paused_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(&pool).await.unwrap();
        assert!(retry_due(&pool, retry_id).await, "precondition: once the wait is over the retry is due");

        PostgresAgentTaskRepository::new(pool.clone()).cancel(task_id).await.unwrap();

        let state: String = sqlx::query_scalar("SELECT state FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "cancelled", "the cancel must move the waiting retry to cancelled");
        assert!(!retry_due(&pool, retry_id).await, "a cancelled task's retry is not due");
    }

    /// REQ-ACI-029 (task 4.2): a run the controller created for a retry, not yet a Job, is cancelled with the task, and its
    /// grant is revoked in the same transaction.
    #[tokio::test]
    async fn cancelling_the_task_cancels_the_run_created_under_its_retry_and_revokes_its_grant() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        let child_run_id: Uuid = sqlx::query_scalar("SELECT child_run_id FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        PostgresAgentRunRepository::new(pool.clone()).create(NewAgentRun {
            id: child_run_id, repo_id, system_id: None, spec_change_id: None,
            agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: None,
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: None, profile_id: Some("test-profile".into()),
            profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        sqlx::query("UPDATE managed_job_retry SET state = 'run_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        let grant = auth::pat::create_agent(&pool, "controller", "retry grant", None).await.unwrap();
        sqlx::query("UPDATE agent_run SET grant_id = $2 WHERE id = $1").bind(child_run_id).bind(grant.id).execute(&pool).await.unwrap();

        PostgresAgentTaskRepository::new(pool.clone()).cancel(task_id).await.unwrap();

        let status: String = sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1").bind(child_run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(status, "cancelled", "the run created under the cancelled retry must be cancelled");
        let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM personal_access_token WHERE id = $1").bind(grant.id).fetch_one(&pool).await.unwrap();
        assert!(revoked, "the grant of the cancelled run must be revoked");
    }

    /// REQ-ACI-029 (task 4.2): "continue now" makes the task's waiting retry due and lifts its deployment's pause, for a
    /// person only. An agent token gets 403 and changes neither.
    #[tokio::test]
    async fn resume_wait_is_for_a_person_only_and_makes_the_waiting_retry_due() {
        use base64::Engine as _;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        // The authorizer decides only for a repository inside an org tree.
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Resume Wait", common::OrgSlug::new(format!("resume_wait_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        crate::tests::bind_and_invalidate(&state, org_id, "resume-agent", metadata::Role::Owner, metadata::Effect::Allow).await;
        let human = crate::tests::authenticated_as(&pool, "alice").await;
        let agent_token = auth::pat::create_agent(&pool, "resume-agent", "resume agent", None).await.unwrap().token;
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{agent_token}")));
        let app = crate::build_app(state.clone());
        let uri = format!("/repos/{repo_id}/tasks/{task_id}/resume-wait");
        let post = |authorization: String| {
            let app = app.clone();
            let uri = uri.clone();
            async move {
                let request = axum::http::Request::builder().method("POST").uri(uri).header("authorization", authorization).body(axum::body::Body::empty()).unwrap();
                app.oneshot(request).await.unwrap().status()
            }
        };
        assert!(!retry_due(&pool, retry_id).await, "precondition: the retry waits for the provider's limit");

        assert_eq!(post(agent).await, StatusCode::FORBIDDEN, "an agent token must not continue a task waiting for a limit");
        let waiting: bool = sqlx::query_scalar("SELECT not_before > now() FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        assert!(waiting, "a refused agent leaves the retry's wait as it was");
        let open: bool = sqlx::query_scalar("SELECT lifted_at IS NULL FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1").bind(deployment).fetch_one(&pool).await.unwrap();
        assert!(open, "a refused agent leaves the deployment's pause as it was");

        assert_eq!(post(human).await, StatusCode::OK);
        assert!(retry_due(&pool, retry_id).await, "a person continued the task: the retry is due");
        let lifted_by: Option<String> = sqlx::query_scalar("SELECT lifted_by FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1").bind(deployment).fetch_one(&pool).await.unwrap();
        assert_eq!(lifted_by.as_deref(), Some("alice"), "the pause records the person who lifted it");
    }

    /// plw 4.49 (REQ-PLW-018, D18): the continuation after a timeout is the only managed child of its parent and has a grant of its own;
    /// cancelling the task before the Job exists ends the waiting retry, the created run and the grant together; a late timeout of the
    /// old run on the cancelled task starts nothing; and the task comes back only by the explicit command of a person, which keeps the
    /// history.
    #[tokio::test]
    async fn a_timeout_continuation_has_one_parent_and_a_cancel_ends_it_with_its_grant() {
        use base64::Engine as _;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        let (child, parent, intent_id): (Uuid, Uuid, Uuid) = sqlx::query_as("SELECT child_run_id, parent_run_id, intent_id FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        // The controller creates the run under the reservation, with the grant of the run.
        let runs = PostgresAgentRunRepository::new(pool.clone());
        let managed = |id: Uuid, parent: Uuid| NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: Some(parent),
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(), provider: None, model_id: None,
            profile_id: Some("test-profile".into()), profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        runs.create(managed(child, parent)).await.unwrap();
        let grant = auth::pat::create_agent_scoped_for_run(&pool, "controller", "agent-run-managed", None, auth::pat::AgentScope::default(), child).await.unwrap();
        runs.set_grant_id(child, "controller", grant.id).await.unwrap();
        sqlx::query("UPDATE managed_job_retry SET state = 'run_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();

        // One parent, one managed child -- whoever asks for a second one.
        let second = runs.create(managed(Uuid::new_v4(), parent)).await;
        assert!(matches!(second, Err(Error::Conflict(_))), "a second managed child of one parent is refused: {second:?}");
        assert!(!retry_due(&pool, retry_id).await, "the continuation waits for the provider");

        // The task is cancelled before the Job exists: the retry, the created run and its grant end together.
        PostgresAgentTaskRepository::new(pool.clone()).cancel(task_id).await.unwrap();
        let (retry_state, run_status, revoked): (String, String, bool) = sqlx::query_as(
            "SELECT retry.state, run.status, (SELECT revoked_at IS NOT NULL FROM personal_access_token WHERE id = $2)
               FROM managed_job_retry retry JOIN agent_run run ON run.id = retry.child_run_id WHERE retry.id = $1",
        ).bind(retry_id).bind(grant.id).fetch_one(&pool).await.unwrap();
        assert_eq!((retry_state.as_str(), run_status.as_str(), revoked), ("cancelled", "cancelled", true));
        sqlx::query("UPDATE managed_job_retry SET not_before = now() - interval '1 second' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        assert!(!retry_due(&pool, retry_id).await, "a cancelled retry is never due, whatever its clock says");

        // The old run reports its timeout late, on the cancelled task: nothing is reserved and the task stays cancelled.
        let late = reserve_retry_paused(&pool, repo_id, intent_id, parent, 3, 0, None, false, 1, 172_800).await.unwrap();
        assert_eq!((late.decision.as_str(), late.retry.is_none()), ("not_retryable", true), "the retry a cancel ended is not handed out again: {late:?}");
        // The same for a chain that never got as far as a retry: the root run times out after its task was cancelled.
        let (other_repo, other_intent, other_root) = fixture(&pool).await;
        classify_root(&pool, other_root, "provider_unavailable").await;
        let other_task: Uuid = sqlx::query_scalar("SELECT task_id FROM managed_job_intent WHERE id = $1").bind(other_intent).fetch_one(&pool).await.unwrap();
        PostgresAgentTaskRepository::new(pool.clone()).cancel(other_task).await.unwrap();
        let never = reserve_retry_paused(&pool, other_repo, other_intent, other_root, 3, 0, None, false, 1, 172_800).await.unwrap();
        assert_eq!((never.decision.as_str(), never.retry.is_none()), ("not_retryable", true), "a timeout on a cancelled task reserves nothing: {never:?}");
        let none: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(other_intent).fetch_one(&pool).await.unwrap();
        assert_eq!(none, 0);
        let task_status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(task_status, "cancelled", "the task is not revived by the timeout of its last run");
        let retries: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE task_id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(retries, 1, "and no second row appears");

        // Back to the queue only by the command of a person; an agent is refused and history stays.
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Reopen After Timeout", common::OrgSlug::new(format!("reopen_timeout_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        crate::tests::bind_and_invalidate(&state, org_id, "reopen-agent", metadata::Role::Owner, metadata::Effect::Allow).await;
        let human = crate::tests::authenticated_as(&pool, "alice").await;
        let agent_token = auth::pat::create_agent(&pool, "reopen-agent", "reopen agent", None).await.unwrap().token;
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{agent_token}")));
        let app = crate::build_app(state.clone());
        let reopen = |authorization: String| {
            let (app, uri) = (app.clone(), format!("/repos/{repo_id}/tasks/{task_id}/reopen"));
            async move {
                let request = axum::http::Request::builder().method("POST").uri(uri).header("authorization", authorization).header("content-type", "application/json").body(axum::body::Body::from("{}")).unwrap();
                app.oneshot(request).await.unwrap().status()
            }
        };
        let events_before: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task_event WHERE task_id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(reopen(agent).await, StatusCode::FORBIDDEN, "an agent cannot bring a cancelled task back");
        let still: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(still, "cancelled");
        assert_eq!(reopen(human).await, StatusCode::OK, "a person can");
        let (status_now, events_after, history): (String, i64, i64) = sqlx::query_as(
            "SELECT task.status, (SELECT count(*) FROM agent_task_event WHERE task_id = task.id),
                    (SELECT count(*) FROM managed_job_retry WHERE task_id = task.id) + (SELECT count(*) FROM agent_run WHERE agent_task_id = task.id)
               FROM agent_task task WHERE task.id = $1",
        ).bind(task_id).fetch_one(&pool).await.unwrap();
        assert!(matches!(status_now.as_str(), "open" | "blocked"), "back in the queue: {status_now}");
        assert!(events_after > events_before, "the return is on the task's record");
        assert_eq!(history, 3, "the retry and both runs stay as history: {history}");
    }

    /// plw 4.49 (REQ-PLW-018, D18): a continuation that already has its Job is cancelled by the existing path for an active run -- the
    /// controller ends the run -- and that ends its grant too, on the record; the grant cannot be used for a late answer afterwards.
    #[tokio::test]
    async fn cancelling_a_continuation_that_has_its_job_revokes_its_grant_on_the_record() {
        use base64::Engine as _;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        let (child, parent): (Uuid, Uuid) = sqlx::query_as("SELECT child_run_id, parent_run_id FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        let runs = PostgresAgentRunRepository::new(pool.clone());
        runs.create(NewAgentRun {
            id: child, repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: Some(parent),
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(), provider: None, model_id: None,
            profile_id: Some("test-profile".into()), profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        let grant = auth::pat::create_agent_scoped_for_run(&pool, "controller", "agent-run-managed", None, auth::pat::AgentScope::default(), child).await.unwrap();
        runs.set_grant_id(child, "controller", grant.id).await.unwrap();
        runs.transition(child, "controller", AgentRunStatus::Running, None, None, &AgentRunUsageReport::default()).await.unwrap();
        sqlx::query("UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();

        // The task's own cancel leaves a run past `created` alone: a Job is behind it. The run ends through its own path.
        PostgresAgentTaskRepository::new(pool.clone()).cancel(task_id).await.unwrap();
        let (status, revoked): (String, bool) = sqlx::query_as("SELECT status, (SELECT revoked_at IS NOT NULL FROM personal_access_token WHERE id = $2) FROM agent_run WHERE id = $1").bind(child).bind(grant.id).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(), revoked), ("running", false), "the running continuation is not touched by the task's cancel itself");

        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Cancel Continuation", common::OrgSlug::new(format!("cancel_cont_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "controller", metadata::Role::Developer, metadata::Effect::Allow).await;
        let token = auth::pat::create(&pool, "controller", "controller", None).await.unwrap().token;
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let app = crate::build_app(state.clone());
        let request = axum::http::Request::builder().method("POST").uri(format!("/repos/{repo_id}/agent-runs/{child}/transition")).header("authorization", basic).header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::json!({"status": "cancelled", "summary": "the task was cancelled"}).to_string())).unwrap();
        assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::OK);

        let (status, revoked): (String, bool) = sqlx::query_as("SELECT status, (SELECT revoked_at IS NOT NULL FROM personal_access_token WHERE id = $2) FROM agent_run WHERE id = $1").bind(child).bind(grant.id).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(), revoked), ("cancelled", true), "the cancelled continuation has no usable grant");
        let on_record: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_provenance WHERE agent_run_id = $1 AND action = 'revoke_agent_run_grant' AND resource_ref = $2").bind(child).bind(grant.id.to_string()).fetch_one(&pool).await.unwrap();
        assert_eq!(on_record, 1, "the revocation is on the record of the run");
    }

    /// plw 4.48 (REQ-PLW-017, D17): a person continuing the task lifts the pause of its deployment, and with it closes the breaker
    /// that held the pause and ends its series; the breaker moves on to a new generation, so the answer of a request that was in flight
    /// cannot change it. A breaker of another deployment is left alone.
    #[tokio::test]
    async fn lifting_the_pause_by_hand_closes_the_breaker_and_ends_its_series() {
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Lift Breaker", common::OrgSlug::new(format!("lift_breaker_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let other = Uuid::new_v4();
        for id in [deployment, other] {
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                .bind(id).bind(org_id.as_uuid()).bind(format!("lift-{}", id.simple())).execute(&pool).await.unwrap();
        }
        // The breaker of the task's deployment is open and the pause holds the deployment; another deployment's breaker is open too.
        sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id, state, consecutive_failures, generation, opened_at, cooldown_until) VALUES ($1, 'open', 0, 4, now(), now() + interval '300 seconds'), ($2, 'open', 0, 7, now(), now() + interval '300 seconds')")
            .bind(deployment).bind(other).execute(&pool).await.unwrap();
        let app = crate::build_app(state.clone());
        let human = crate::tests::authenticated_as(&pool, "alice").await;
        let request = axum::http::Request::builder().method("POST").uri(format!("/repos/{repo_id}/tasks/{task_id}/resume-wait")).header("authorization", human).body(axum::body::Body::empty()).unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["breakers_closed"], 1, "{body}");
        assert!(retry_due(&pool, retry_id).await);

        let row = |id: Uuid| {
            let pool = pool.clone();
            async move { sqlx::query_as::<_, (String, i32, i64, bool)>("SELECT state, consecutive_failures, generation, cooldown_until IS NULL FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1").bind(id).fetch_one(&pool).await.unwrap() }
        };
        assert_eq!(row(deployment).await, ("closed".to_owned(), 0, 5, true), "closed, series ended, a new generation");
        assert_eq!(row(other).await, ("open".to_owned(), 0, 7, false), "the breaker of a deployment the task does not use is left alone");
    }

    /// REQ-ACI-030 (task 4.4): two controllers reserve the continuation of one parent at the same moment. Exactly one retry
    /// row and one child run result; each caller that gets a retry gets that same child.
    #[tokio::test]
    async fn two_controllers_reserving_one_parent_at_once_make_one_continuation() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'test_failed', '{}'::jsonb)")
            .bind(parent_run_id).execute(&pool).await.unwrap();

        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let controllers: Vec<_> = (0..2).map(|_| {
            let pool = pool.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, 300, 172_800).await
            })
        }).collect();
        let mut children = Vec::new();
        for controller in controllers {
            // A refused controller (a unique violation) returns an error and writes nothing; it is not a child.
            if let Ok(reservation) = controller.await.unwrap() {
                children.extend(reservation.retry.map(|retry| retry.child_run_id));
            }
        }

        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1 AND parent_run_id = $2")
            .bind(intent_id).bind(parent_run_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 1, "one continuation of the parent");
        let child: Uuid = sqlx::query_scalar("SELECT child_run_id FROM managed_job_retry WHERE intent_id = $1 AND parent_run_id = $2")
            .bind(intent_id).bind(parent_run_id).fetch_one(&pool).await.unwrap();
        assert!(!children.is_empty(), "at least one controller got the continuation");
        assert!(children.iter().all(|c| *c == child), "every controller that got a retry got the same child: {children:?} vs {child}");
    }

    /// REQ-ACI-030 (task 4.4): a parent that is no longer its intent's latest run reserves nothing.
    #[tokio::test]
    async fn a_parent_that_is_not_the_intents_latest_run_reserves_nothing() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, parent_run_id) = fixture(&pool).await;
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'test_failed', '{}'::jsonb)")
            .bind(parent_run_id).execute(&pool).await.unwrap();
        let task_id: Uuid = sqlx::query_scalar("SELECT task_id FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        let newer_run_id = Uuid::new_v4();
        PostgresAgentRunRepository::new(pool.clone()).create(NewAgentRun {
            id: newer_run_id, repo_id, system_id: None, spec_change_id: None,
            agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: None,
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: None, profile_id: Some("test-profile".into()),
            profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET run_id = $2 WHERE id = $1").bind(intent_id).bind(newer_run_id).execute(&pool).await.unwrap();

        let result = reserve_retry_paused(&pool, repo_id, intent_id, parent_run_id, 3, 0, None, false, 300, 172_800).await;

        assert!(result.is_err(), "a stale parent is refused");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_retry WHERE intent_id = $1").bind(intent_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 0, "a refused stale parent writes no retry");
    }

    /// Links the task to a fresh product-process execution in the given status and returns the execution id. The execution
    /// hangs off the repository's standing operations change -- the same row the real launch path needs.
    async fn execution_for(pool: &PgPool, repo_id: RepoId, task_id: Uuid, status: &str) -> Uuid {
        let change = spec::SpecStore::new(pool.clone()).ensure_operations_change(repo_id).await.unwrap();
        let execution_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO product_process_execution
                (id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition, current_stage_id, idempotency_key, started_by, status)
             VALUES ($1, $2, $3, 'seam', 'sha', 'sha', 1, '{}'::jsonb, 'stage', $4, 'alice', $5)",
        ).bind(execution_id).bind(repo_id.as_uuid()).bind(change.id).bind(format!("seam-{execution_id}")).bind(status)
            .execute(pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2 WHERE id = $1").bind(task_id).bind(execution_id).execute(pool).await.unwrap();
        execution_id
    }

    async fn execution_status(pool: &PgPool, execution_id: Uuid) -> String {
        sqlx::query_scalar("SELECT status FROM product_process_execution WHERE id = $1").bind(execution_id).fetch_one(pool).await.unwrap()
    }

    async fn end_the_wait(pool: &PgPool, retry_id: Uuid, deployment: Uuid) {
        sqlx::query("UPDATE managed_job_retry SET not_before = now() - interval '1 second' WHERE id = $1").bind(retry_id).execute(pool).await.unwrap();
        sqlx::query("UPDATE model_deployment_pause SET paused_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(pool).await.unwrap();
    }

    /// The run the controller creates for a waiting retry, before any Job exists.
    async fn create_child_run(pool: &PgPool, repo_id: RepoId, task_id: Uuid, retry_id: Uuid) -> Uuid {
        let child_run_id: Uuid = sqlx::query_scalar("SELECT child_run_id FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(pool).await.unwrap();
        PostgresAgentRunRepository::new(pool.clone()).create(NewAgentRun {
            id: child_run_id, repo_id, system_id: None, spec_change_id: None,
            agent_task_id: Some(task_id), repository_change_id: None, parent_run_id: None,
            subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: None, profile_id: Some("test-profile".into()),
            profile_version: Some(1), deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        child_run_id
    }

    /// Seam with workbench D7 / REQ-PLW-006: a retry waiting for a model limit, with no run yet, does not hold the pause.
    #[tokio::test]
    async fn a_pause_is_confirmed_while_a_retry_waits_for_a_limit_without_a_run() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, _retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        let execution_id = execution_for(&pool, repo_id, task_id, "pausing").await;

        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_pause(repo_id, execution_id, "controller").await.unwrap();

        assert!(confirmed, "a retry that only waits is a safe boundary");
        assert_eq!(execution_status(&pool, execution_id).await, "paused");
    }

    /// The same boundary when the controller already created the retry's run: it is still `created`, no Job behind it.
    #[tokio::test]
    async fn a_pause_is_confirmed_while_the_waiting_retry_has_only_a_created_run() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        create_child_run(&pool, repo_id, task_id, retry_id).await;
        sqlx::query("UPDATE managed_job_retry SET state = 'run_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        let execution_id = execution_for(&pool, repo_id, task_id, "pausing").await;

        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_pause(repo_id, execution_id, "controller").await.unwrap();

        assert!(confirmed);
        assert_eq!(execution_status(&pool, execution_id).await, "paused");
    }

    /// Regression: work that already has a Job stays active work -- the pause waits for the controller to bring it down.
    #[tokio::test]
    async fn a_retry_with_a_job_still_holds_the_pause() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        create_child_run(&pool, repo_id, task_id, retry_id).await;
        sqlx::query("UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        let execution_id = execution_for(&pool, repo_id, task_id, "pausing").await;

        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_pause(repo_id, execution_id, "controller").await.unwrap();

        assert!(!confirmed, "a retry in job_created is active work");
        assert_eq!(execution_status(&pool, execution_id).await, "pausing");

        // The Job's run reached a terminal state but the controller has not reconciled the retry yet: still active work.
        sqlx::query("UPDATE agent_run SET status = 'failed' WHERE agent_task_id = $1 AND status = 'created'").bind(task_id).execute(&pool).await.unwrap();
        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_pause(repo_id, execution_id, "controller").await.unwrap();
        assert!(!confirmed, "an unreconciled job_created retry holds the pause by itself");
    }

    /// Regression: a run that is running holds the pause even when it belongs to a retry.
    #[tokio::test]
    async fn a_running_run_of_a_retry_still_holds_the_pause() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        let child = create_child_run(&pool, repo_id, task_id, retry_id).await;
        sqlx::query("UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET status = 'running' WHERE id = $1").bind(child).execute(&pool).await.unwrap();
        // Take the retry out of the picture: only the run itself can hold the pause now.
        sqlx::query("UPDATE managed_job_retry SET state = 'finished' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        let execution_id = execution_for(&pool, repo_id, task_id, "pausing").await;

        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_pause(repo_id, execution_id, "controller").await.unwrap();

        assert!(!confirmed, "a running run is active work");
    }

    /// D7: a paused execution keeps its retry out of the controller's due list after the limit resets; resume gives it back.
    #[tokio::test]
    async fn a_retry_whose_wait_ended_is_not_due_while_its_execution_is_paused() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        let execution_id = execution_for(&pool, repo_id, task_id, "paused").await;
        end_the_wait(&pool, retry_id, deployment).await;

        assert!(!retry_due(&pool, retry_id).await, "a paused execution must not dispatch a retry");

        sqlx::query("UPDATE product_process_execution SET status = 'active' WHERE id = $1").bind(execution_id).execute(&pool).await.unwrap();
        assert!(retry_due(&pool, retry_id).await, "after resume the retry is due again");
    }

    /// The `job_created` branch of the due list is not gated by the execution: its work already runs and the controller
    /// must bring it to a terminal state even during a pause.
    #[tokio::test]
    async fn a_retry_with_a_finished_job_is_still_due_while_its_execution_is_paused() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, _deployment) = waiting_retry_fixture(&pool).await;
        let child = create_child_run(&pool, repo_id, task_id, retry_id).await;
        sqlx::query("UPDATE managed_job_retry SET state = 'job_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET status = 'failed' WHERE id = $1").bind(child).execute(&pool).await.unwrap();
        execution_for(&pool, repo_id, task_id, "paused").await;

        assert!(retry_due(&pool, retry_id).await, "work that already ran is reconciled during a pause");
    }

    /// D7: "continue now" cannot make a retry due under a paused execution.
    #[tokio::test]
    async fn resume_wait_is_refused_while_the_execution_is_not_active() {
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Resume Wait Paused", common::OrgSlug::new(format!("resume_wait_paused_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let human = crate::tests::authenticated_as(&pool, "alice").await;
        let execution_id = execution_for(&pool, repo_id, task_id, "paused").await;
        let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT not_before FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        let app = crate::build_app(state.clone());
        let uri = format!("/repos/{repo_id}/tasks/{task_id}/resume-wait");
        let post = || {
            let app = app.clone();
            let request = axum::http::Request::builder().method("POST").uri(uri.clone()).header("authorization", human.clone()).body(axum::body::Body::empty()).unwrap();
            async move { app.oneshot(request).await.unwrap().status() }
        };

        assert_eq!(post().await, StatusCode::CONFLICT, "a paused execution refuses to continue its waiting retry");
        let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT not_before FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        assert_eq!(after, before, "a refused resume-wait leaves not_before as it was");
        let open: bool = sqlx::query_scalar("SELECT lifted_at IS NULL FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1").bind(deployment).fetch_one(&pool).await.unwrap();
        assert!(open, "a refused resume-wait leaves the deployment's pause as it was");

        sqlx::query("UPDATE product_process_execution SET status = 'active' WHERE id = $1").bind(execution_id).execute(&pool).await.unwrap();
        assert_eq!(post().await, StatusCode::OK, "an active execution continues as before");
    }

    /// Seam with REQ-PLW-007 / REQ-ACI-029: confirming a cancellation cancels the waiting retry and the run created under it,
    /// revokes that run's grant, and leaves nothing for the controller's due list.
    #[tokio::test]
    async fn confirming_a_cancellation_cancels_the_waiting_retry_its_run_and_grant() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        let child = create_child_run(&pool, repo_id, task_id, retry_id).await;
        sqlx::query("UPDATE managed_job_retry SET state = 'run_created' WHERE id = $1").bind(retry_id).execute(&pool).await.unwrap();
        let grant = auth::pat::create_agent(&pool, "controller", "retry grant", None).await.unwrap();
        sqlx::query("UPDATE agent_run SET grant_id = $2 WHERE id = $1").bind(child).bind(grant.id).execute(&pool).await.unwrap();
        let execution_id = execution_for(&pool, repo_id, task_id, "cancelling").await;
        end_the_wait(&pool, retry_id, deployment).await;

        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_cancellation(repo_id, execution_id, "controller").await.unwrap();

        assert!(confirmed, "a retry that only waits does not hold the cancellation");
        assert_eq!(execution_status(&pool, execution_id).await, "cancelled");
        let state: String = sqlx::query_scalar("SELECT state FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "cancelled", "the waiting retry is cancelled with its task");
        let run: String = sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1").bind(child).fetch_one(&pool).await.unwrap();
        assert_eq!(run, "cancelled", "the run created under the retry is cancelled");
        let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM personal_access_token WHERE id = $1").bind(grant.id).fetch_one(&pool).await.unwrap();
        assert!(revoked, "the grant of the cancelled run is revoked");
        assert!(!retry_due(&pool, retry_id).await, "a cancelled retry is not due");
    }

    /// A deployment whose provider limit is shut for an hour. The pause row exists before any intent names the deployment:
    /// every test of this module shares one database and any test's sweep may lease any due intent, so an intent must
    /// never be visible before its pause is.
    async fn paused_deployment(pool: &PgPool) -> Uuid {
        let deployment = Uuid::new_v4();
        sqlx::query("INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source) VALUES ($1, now() + interval '1 hour', 'provider_header')")
            .bind(deployment).execute(pool).await.unwrap();
        deployment
    }

    /// A sweep that picks only this intent: the tests of this module share one database, and a test that sweeps the whole of it
    /// takes the fixtures of the others (see [`list_due_among`]).
    async fn sweep_of_intents_profile(pool: &PgPool, intent_id: Uuid) -> Vec<Uuid> {
        list_due_among(pool, Uuid::new_v4(), &[intent_id]).await.unwrap().into_iter().map(|intent| intent.id).collect()
    }

    /// Sweeps until the intent has been handed out (by this call or another test's) or `rounds` sweeps gave up. One sweep
    /// returns at most 100 due intents and every test of this module leaves some behind in the shared database, so a single
    /// sweep may not reach the intent under test.
    async fn handed_out_within(pool: &PgPool, intent_id: Uuid, rounds: u32) -> bool {
        for _ in 0..rounds {
            let due: Vec<Uuid> = sweep_of_intents_profile(pool, intent_id).await;
            if due.contains(&intent_id) || was_leased(pool, intent_id).await {
                return true;
            }
        }
        false
    }

    async fn was_leased(pool: &PgPool, intent_id: Uuid) -> bool {
        sqlx::query_scalar("SELECT lease_owner IS NOT NULL FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(pool).await.unwrap()
    }

    /// REQ-ACI-028 (live run 6.1): a NEW intent on a paused deployment gets no run, claim or Job. The controller's sweep
    /// is the path that found it in the live run (the direct lease is refused, the sweep five seconds later was not), so the
    /// sweep itself must not return it -- no lease taken, the task stays open -- until the pause ends or a person lifts it.
    #[tokio::test]
    async fn a_new_intent_on_a_paused_deployment_is_not_due_until_the_pause_ends() {
        let pool = test_support::ephemeral_db_pool().await;
        let deployment = paused_deployment(&pool).await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("held-intent-{repo_id}")).bind(format!("/tmp/held-intent-{repo_id}")).execute(&pool).await.unwrap();
        let task = PostgresAgentTaskRepository::new(pool.clone())
            .create(Uuid::new_v4(), repo_id, "held intent", "paused deployment", AgentTaskPriority::Normal, "author", None, None, &[]).await.unwrap();
        let intent_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO managed_job_intent
                (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, selection_explanation, deployment_catalog_entity_id)
             VALUES ($1, $2, $3, $4, $4, 'test-profile', 1, 1, 'pending', '{}', $5)",
        ).bind(intent_id).bind(repo_id.as_uuid()).bind(task.id).bind(format!("held-{intent_id}")).bind(deployment).execute(&pool).await.unwrap();

        let due: Vec<Uuid> = sweep_of_intents_profile(&pool, intent_id).await;

        assert!(!due.contains(&intent_id), "the sweep must not hand out a new intent whose deployment is paused");
        assert!(!was_leased(&pool, intent_id).await, "a held intent takes no lease, from this sweep or any other");
        let task_status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1").bind(task.id).fetch_one(&pool).await.unwrap();
        assert_eq!(task_status, "open", "a held intent leaves its task open");

        sqlx::query("UPDATE model_deployment_pause SET lifted_by = 'alice', lifted_at = now() WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(&pool).await.unwrap();
        // Another test's sweep may have taken it first: a lease on the lifted intent is the same fact as "it was due".
        assert!(handed_out_within(&pool, intent_id, 10).await, "once the pause is lifted the same intent is due");
    }

    /// SDEL L1 (REQ-SDEL-005): a change-level hold keeps both an undispatched task and an existing pending intent away from
    /// the controller; releasing the change makes both available without a second release.
    #[tokio::test]
    async fn a_change_hold_keeps_undispatched_tasks_and_pending_intents_away_from_the_controller() {
        let pool = test_support::ephemeral_db_pool().await;
        let deployment = paused_deployment(&pool).await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("sdel-held-{repo_id}")).bind(format!("/tmp/sdel-held-{repo_id}")).execute(&pool).await.unwrap();
        let change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, repo_id, kind, status, execution_release) VALUES ($1, $2, 'operations', 'IN_PROGRESS', 'held')")
            .bind(change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let undispatched = tasks.create(Uuid::new_v4(), repo_id, "held undispatched", "", AgentTaskPriority::Normal, "author", None, Some(change_id), &["coding".to_string()]).await.unwrap();
        let with_intent = tasks.create(Uuid::new_v4(), repo_id, "held intent", "", AgentTaskPriority::Normal, "author", None, Some(change_id), &["coding".to_string()]).await.unwrap();
        let intent_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO managed_job_intent
                (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, selection_explanation, deployment_catalog_entity_id)
             VALUES ($1, $2, $3, $4, $4, 'test-profile', 1, 1, 'pending', '{}', $5)",
        ).bind(intent_id).bind(repo_id.as_uuid()).bind(with_intent.id).bind(format!("sdel-{intent_id}")).bind(deployment).execute(&pool).await.unwrap();

        let offered = undispatched_tasks(&pool, 0, &[repo_id.as_uuid()]).await.unwrap();
        assert!(!offered.iter().any(|task| task.task_id == undispatched.id), "a held task is not offered to the sweep");
        assert!(!sweep_of_intents_profile(&pool, intent_id).await.contains(&intent_id), "a held intent is not leased");

        tasks.release_execution_for_change(change_id, repo_id, "owner", "ready").await.unwrap();
        sqlx::query("UPDATE model_deployment_pause SET lifted_by = 'alice', lifted_at = now() WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(&pool).await.unwrap();
        let offered = undispatched_tasks(&pool, 0, &[repo_id.as_uuid()]).await.unwrap();
        assert!(offered.iter().any(|task| task.task_id == undispatched.id), "release makes the task dispatchable");
        assert!(handed_out_within(&pool, intent_id, 10).await, "release makes the pending intent due");
    }

    /// The pause holds new work only: an intent whose Job already ran is reconciled to its terminal state during a pause.
    #[tokio::test]
    async fn an_intent_with_a_finished_job_is_still_due_while_its_deployment_is_paused() {
        let pool = test_support::ephemeral_db_pool().await;
        let (_repo_id, intent_id, _run_id) = fixture(&pool).await;
        let deployment = paused_deployment(&pool).await;
        sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = $2, lease_owner = NULL, lease_expires_at = NULL WHERE id = $1").bind(intent_id).bind(deployment).execute(&pool).await.unwrap();

        // Another test's sweep may have taken it first: a lease is the same fact as "it was due".
        assert!(handed_out_within(&pool, intent_id, 10).await, "a job_created intent is not held by the pause");
    }

    /// REQ-ACI-029 (task 4.3): a task whose chain waits for the provider's limit says so in its REST and MCP answers --
    /// the deployment, where the reset came from, when it continues, how much of the allowed wait is spent -- and a task
    /// that does not wait carries no such field at all (not an empty one, not "0 seconds").
    #[tokio::test]
    async fn a_task_that_waits_for_a_limit_says_so_in_its_api_and_one_that_does_not_says_nothing() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, task_id, retry_id, deployment) = waiting_retry_fixture(&pool).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Wait Api", common::OrgSlug::new(format!("wait_api_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let basic = crate::tests::authenticated_as(&pool, "alice").await;
        let bearer = format!("Bearer {}", auth::pat::create(&pool, "alice", "wait api", None).await.unwrap().token);
        let app = crate::build_app(state.clone());
        let get = |uri: String| {
            let app = app.clone();
            let basic = basic.clone();
            async move {
                let response = app.oneshot(Request::builder().uri(uri).header("authorization", basic).body(Body::empty()).unwrap()).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
            }
        };
        let session = crate::tests::mcp_initialize(&app).await;
        let mcp_task = |session: String, bearer: String| {
            let app = app.clone();
            async move {
                let answer = crate::tests::mcp_call_tool(&app, &session, Some(&bearer), "list_tasks", serde_json::json!({"repo_id": repo_id.as_uuid(), "status": "in_progress"})).await;
                answer["result"]["structuredContent"]["tasks"].as_array().unwrap_or_else(|| panic!("{answer}")).iter().find(|task| task["id"] == task_id.to_string()).cloned().expect("the task is listed")
            }
        };

        let rest_one = get(format!("/repos/{repo_id}/tasks/{task_id}")).await;
        let rest_list = get(format!("/repos/{repo_id}/tasks")).await;
        let rest_listed = rest_list.as_array().unwrap().iter().find(|task| task["id"] == task_id.to_string()).unwrap().clone();
        let mcp_one = mcp_task(session.clone(), bearer.clone()).await;
        for (surface, task) in [("REST get", &rest_one), ("REST list", &rest_listed), ("MCP list_tasks", &mcp_one)] {
            let wait = &task["model_limit_wait"];
            assert_eq!(wait["limit_source"], "provider_header", "{surface}: {task}");
            assert_eq!(wait["deployment_id"], deployment.to_string(), "{surface}");
            assert_eq!(wait["limit_seconds"], 172_800, "{surface}");
            let waited = wait["waited_seconds"].as_i64().unwrap();
            assert!((595..=605).contains(&waited), "{surface}: waited {waited} s, the provider asked for 600");
            let resumes_at = chrono::DateTime::parse_from_rfc3339(wait["resumes_at"].as_str().unwrap()).unwrap();
            assert!(resumes_at > chrono::Utc::now(), "{surface}: the wait ends in the future");
        }

        let stored: Option<i32> = sqlx::query_scalar("SELECT wait_limit_seconds FROM managed_job_retry WHERE id = $1").bind(retry_id).fetch_one(&pool).await.unwrap();
        assert_eq!(stored, Some(172_800), "the reservation stores the limit the chain waits under");

        end_the_wait(&pool, retry_id, deployment).await;
        let rest_after = get(format!("/repos/{repo_id}/tasks/{task_id}")).await;
        let mcp_after = mcp_task(session, bearer).await;
        assert!(rest_after.get("model_limit_wait").is_none(), "a task whose wait is over does not wait: {rest_after}");
        assert!(mcp_after.get("model_limit_wait").is_none(), "{mcp_after}");
    }

    #[tokio::test]
    async fn start_diagnostics_are_durable_before_a_run_and_bound_to_the_task() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("start-diagnostic-{repo_id}")).bind("/tmp/unused").execute(&pool).await.unwrap();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Diagnostics", common::OrgSlug::new(format!("diag_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let basic = crate::tests::authenticated_as(&pool, "alice").await;
        let app = crate::build_app(state.clone());
        let task = PostgresAgentTaskRepository::new(pool.clone()).create(Uuid::new_v4(), repo_id, "diagnose", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let body = serde_json::json!({"operation_key": format!("managed:{repo_id}:{}", task.id), "code": "catalog_unavailable"});
        for _ in 0..3 {
            let request = Request::builder().method("POST").uri(format!("/repos/{repo_id}/tasks/{}/start-diagnostics", task.id))
                .header("authorization", basic.clone()).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
            assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::NO_CONTENT);
        }
        let events = metadata::agent_task_event::list(&pool, task.id, 0, 100).await.unwrap();
        let facts: Vec<_> = events.iter().filter(|e| e.kind == "diagnostic").collect();
        assert_eq!(facts.len(), 1, "polling does not flood history");
        assert_eq!(facts[0].data["stage"], "configuration");
        assert_eq!(facts[0].data["code"], "catalog_unavailable");
        assert!(facts[0].data["last_progress_at"].is_null());
        assert!(facts[0].run_id.is_none());
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE agent_task_id = $1").bind(task.id).fetch_one(&pool).await.unwrap();
        assert_eq!(runs, 0);
    }

    /// STS 1.1 (REQ-STS-001, REQ-STS-003): reserving an intent copies the task's start time and the profile's concurrency
    /// limit onto it, so the lease can later be gated by both without asking the task or the catalog again. A task with no
    /// start time gives an intent with none.
    #[tokio::test]
    async fn a_reserved_intent_carries_its_tasks_start_time_and_its_profiles_limit() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("sts-reserve-{repo_id}")).bind(format!("/tmp/sts-reserve-{repo_id}")).execute(&pool).await.unwrap();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Sts Reserve", common::OrgSlug::new(format!("sts_reserve_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let basic = crate::tests::authenticated_as(&pool, "alice").await;
        let app = crate::build_app(state.clone());
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let scheduled = tasks.create(Uuid::new_v4(), repo_id, "scheduled", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let plain = tasks.create(Uuid::new_v4(), repo_id, "plain", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        sqlx::query("UPDATE agent_task SET start_not_before = now() + interval '6 hours' WHERE id = $1").bind(scheduled.id).execute(&pool).await.unwrap();

        for (task_id, key) in [(scheduled.id, "sts-scheduled"), (plain.id, "sts-plain")] {
            let request = Request::builder().method("POST").uri(format!("/repos/{repo_id}/managed-job-intents"))
                .header("authorization", basic.clone()).header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"dedup_key": key, "task_id": task_id, "profile_id": "p", "profile_version": 1, "max_concurrency": 3}).to_string())).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert!(response.status().is_success(), "{}", response.status());
        }

        let carried = |task_id: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (bool, Option<i32>)>(
                    "SELECT intent.start_not_before IS NOT DISTINCT FROM task.start_not_before, intent.max_concurrency
                       FROM managed_job_intent intent JOIN agent_task task ON task.id = intent.task_id WHERE intent.task_id = $1",
                ).bind(task_id).fetch_one(&pool).await.unwrap()
            }
        };
        assert_eq!(carried(scheduled.id).await, (true, Some(3)), "the intent has the task's start time and the profile's limit");
        let has_time: bool = sqlx::query_scalar("SELECT start_not_before IS NOT NULL FROM managed_job_intent WHERE task_id = $1").bind(scheduled.id).fetch_one(&pool).await.unwrap();
        assert!(has_time, "the scheduled task's intent carries a time, not NULL");
        assert_eq!(carried(plain.id).await, (true, Some(3)), "a task with no time gives an intent with none (NULL is NULL)");
        let none: bool = sqlx::query_scalar("SELECT start_not_before IS NULL FROM managed_job_intent WHERE task_id = $1").bind(plain.id).fetch_one(&pool).await.unwrap();
        assert!(none);

        // A task that goes through the queue again (its first intent ended blocked, the task is open) is reserved on the same
        // intent: the new reservation takes the task's time and the limit as they are now, not as they were.
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked' WHERE task_id = $1").bind(scheduled.id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET start_not_before = now() + interval '20 hours' WHERE id = $1").bind(scheduled.id).execute(&pool).await.unwrap();
        let request = Request::builder().method("POST").uri(format!("/repos/{repo_id}/managed-job-intents"))
            .header("authorization", basic.clone()).header("content-type", "application/json")
            .body(Body::from(serde_json::json!({"dedup_key": "sts-scheduled", "task_id": scheduled.id, "profile_id": "p", "profile_version": 1, "max_concurrency": 5}).to_string())).unwrap();
        assert!(app.clone().oneshot(request).await.unwrap().status().is_success());
        let (hours, limit): (f64, Option<i32>) = sqlx::query_as("SELECT (EXTRACT(EPOCH FROM (start_not_before - now())) / 3600)::float8, max_concurrency FROM managed_job_intent WHERE task_id = $1")
            .bind(scheduled.id).fetch_one(&pool).await.unwrap();
        assert!((19.0..=20.1).contains(&hours), "the intent took the task's new time: {hours} h ahead");
        assert_eq!(limit, Some(5), "and the profile's new limit");
    }

    // ---- scheduled-task-start 1.2: a lease is given by time and by free slot, in queue order ----------------------------------

    /// One queue under test: its own profile name, so that the slot count of other tests of this module (they share a database)
    /// never counts here, and its own repository.
    struct Queue {
        pool: PgPool,
        repo_id: RepoId,
        profile: String,
        ids: Vec<Uuid>,
        tasks: Vec<Uuid>,
    }

    /// Puts `specs` -- (priority, seconds until the task may start) -- into one queue of a profile with `limit` slots. All
    /// intents appear in one transaction, so that no other test's sweep can see only a part of them, and in the order given.
    async fn queue(pool: &PgPool, limit: i32, specs: &[(AgentTaskPriority, Option<i64>)]) -> Queue {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("sts-queue-{repo_id}")).bind(format!("/tmp/sts-queue-{repo_id}")).execute(pool).await.unwrap();
        let profile = format!("sts-queue-{}", Uuid::new_v4().simple());
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let mut made = Vec::new();
        for (priority, _) in specs {
            made.push(tasks.create(Uuid::new_v4(), repo_id, "queued", "", *priority, "alice", None, None, &[]).await.unwrap().id);
        }
        let mut transaction = pool.begin().await.unwrap();
        let mut ids = Vec::new();
        for ((_, start_in), task_id) in specs.iter().zip(made.iter().copied()) {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO managed_job_intent
                    (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, selection_explanation,
                     max_concurrency, start_not_before, created_at)
                 VALUES ($1, $2, $3, $4, $4, $5, 1, 1, 'pending', '{}', $6,
                         CASE WHEN $7::bigint IS NULL THEN NULL ELSE now() + ($7::bigint * interval '1 second') END, clock_timestamp())",
            ).bind(id).bind(repo_id.as_uuid()).bind(task_id).bind(format!("queue-{id}")).bind(&profile).bind(limit).bind(*start_in)
                .execute(&mut *transaction).await.unwrap();
            ids.push(id);
        }
        transaction.commit().await.unwrap();
        Queue { pool: pool.clone(), repo_id, profile, ids, tasks: made }
    }

    impl Queue {
        /// Sweeps once and returns which intents of this queue hold a lease now (from this sweep or another test's).
        async fn sweep_and_leased(&self) -> Vec<Uuid> {
            list_due_among(&self.pool, Uuid::new_v4(), &self.ids).await.unwrap();
            self.leased().await
        }

        async fn leased(&self) -> Vec<Uuid> {
            sqlx::query_scalar("SELECT id FROM managed_job_intent WHERE profile_id = $1 AND lease_expires_at > now() AND state = 'pending' ORDER BY created_at")
                .bind(&self.profile).fetch_all(&self.pool).await.unwrap()
        }

        /// The leased intent ends (the Job is done): it leaves the queue and frees its slot.
        async fn finish(&self, id: Uuid) {
            sqlx::query("UPDATE managed_job_intent SET state = 'blocked', lease_owner = NULL, lease_expires_at = NULL WHERE id = $1")
                .bind(id).execute(&self.pool).await.unwrap();
        }
    }

    /// REQ-STS-003: an open task that has no intent is offered to the controller, one that has any intent (even a blocked one) or
    /// is not open is not, and a task that opened a moment ago is left to its own event.
    #[tokio::test]
    async fn an_open_task_without_an_intent_is_offered_and_every_other_task_is_not() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("sts-undispatched-{repo_id}")).bind(format!("/tmp/sts-undispatched-{repo_id}")).execute(&pool).await.unwrap();
        let make = |tags: &'static [&'static str]| {
            let tasks = PostgresAgentTaskRepository::new(pool.clone());
            let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
            async move { tasks.create(Uuid::new_v4(), repo_id, "t", "", AgentTaskPriority::Normal, "alice", None, None, &tags).await.unwrap().id }
        };
        let tagged = make(&["coding"]).await;
        let named_agent = make(&["claude-manual", "agent:deepseek-v4-pro"]).await;
        // Not a request for a managed agent: no tag, another tag, a bare agent prefix. None of them is offered.
        let _untagged = make(&[]).await;
        let _other_tag = make(&["claude-manual"]).await;
        let _bare_prefix = make(&["agent:"]).await;
        let with_intent = make(&["coding"]).await;
        let with_blocked_intent = make(&["coding"]).await;
        let taken = make(&["coding"]).await;
        let scheduled = make(&["coding"]).await;
        sqlx::query("UPDATE agent_task SET start_not_before = now() + interval '1 day' WHERE id = $1").bind(scheduled).execute(&pool).await.unwrap();
        let due_now = make(&["coding"]).await;
        sqlx::query("UPDATE agent_task SET start_not_before = now() - interval '1 minute' WHERE id = $1").bind(due_now).execute(&pool).await.unwrap();
        for (task_id, state) in [(with_intent, "pending"), (with_blocked_intent, "blocked")] {
            sqlx::query(
                "INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, selection_explanation, max_concurrency)
                 VALUES ($1, $2, $3, $4, $4, 'p', 1, 1, $5, '{}', 1)",
            ).bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(task_id).bind(format!("undispatched-{task_id}")).bind(state).execute(&pool).await.unwrap();
        }
        sqlx::query("UPDATE agent_task SET status = 'in_progress' WHERE id = $1").bind(taken).execute(&pool).await.unwrap();
        let mine = |offered: Vec<UndispatchedTask>| offered.into_iter().filter(|task| task.repo_id == repo_id.as_uuid()).collect::<Vec<_>>();

        let offered = mine(undispatched_tasks(&pool, 0, &[repo_id.as_uuid()]).await.unwrap());
        let mut offered_ids: Vec<Uuid> = offered.iter().map(|task| task.task_id).collect();
        offered_ids.sort();
        let mut expected = vec![tagged, named_agent, due_now];
        expected.sort();
        assert_eq!(offered_ids, expected, "only open tasks that ask for an agent, without an intent, whose time has come (or has none), not the scheduled one: {offered:?}");
        assert!(offered.iter().all(|task| task.skill_tags.iter().any(|tag| tag == "coding" || tag == "agent:deepseek-v4-pro") && !task.coding_ready), "hand-made tagged tasks: {offered:?}");

        assert!(mine(undispatched_tasks(&pool, 3600, &[repo_id.as_uuid()]).await.unwrap()).is_empty(), "a task that opened just now is left to its own event");
    }

    /// REQ-STS-003: a profile never has more leased intents than its limit, the rest wait, and the slots go to the waiting ones
    /// in queue order as the leased ones end. Nothing is dropped.
    #[tokio::test]
    async fn a_profile_runs_no_more_intents_than_its_limit_and_the_queue_drains_in_order() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 2, &[(AgentTaskPriority::Normal, None); 5]).await;
        let mut started: Vec<Uuid> = Vec::new();

        for _ in 0..20 {
            let leased = queue.sweep_and_leased().await;
            assert!(leased.len() <= 2, "a profile of 2 slots has {} leased intents", leased.len());
            for id in &leased {
                if !started.contains(id) {
                    started.push(*id);
                }
            }
            match leased.first() {
                Some(id) => queue.finish(*id).await,
                None => break,
            }
        }

        assert_eq!(started, queue.ids, "every intent of the queue was leased once, in the order it was queued");
    }

    /// REQ-STS-001: an intent whose time has not come is not leased, and is when it has.
    #[tokio::test]
    async fn an_intent_is_not_leased_before_its_start_time() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 5, &[(AgentTaskPriority::Normal, Some(3600)), (AgentTaskPriority::Normal, None)]).await;

        let leased = queue.sweep_and_leased().await;

        assert_eq!(leased, vec![queue.ids[1]], "only the intent with no start time is leased; slots are free");
        sqlx::query("UPDATE managed_job_intent SET start_not_before = now() - interval '1 second' WHERE id = $1").bind(queue.ids[0]).execute(&pool).await.unwrap();
        assert!(queue.sweep_and_leased().await.contains(&queue.ids[0]), "when its time has come the same intent is leased");
    }

    /// F1: the slots go by task priority first, then start time, then the time of queueing.
    #[tokio::test]
    async fn the_queue_gives_a_slot_to_the_more_urgent_task_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Low, None), (AgentTaskPriority::Urgent, None), (AgentTaskPriority::Normal, None)]).await;
        let mut order = Vec::new();

        for _ in 0..10 {
            let leased = queue.sweep_and_leased().await;
            let Some(id) = leased.first().copied() else { break };
            order.push(id);
            queue.finish(id).await;
        }

        assert_eq!(order, vec![queue.ids[1], queue.ids[2], queue.ids[0]], "urgent, then normal, then low");
    }

    /// REQ-STS-003: two sweeps at the same moment, one free slot: exactly one intent is leased. Repeated, because a race shows
    /// itself only some of the time.
    #[tokio::test]
    async fn two_sweeps_at_once_do_not_give_the_last_slot_twice() {
        let pool = test_support::ephemeral_db_pool().await;
        for round in 0..10 {
            let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None); 4]).await;
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let sweeps: Vec<_> = (0..2).map(|_| {
                let (pool, barrier, ids) = (pool.clone(), barrier.clone(), queue.ids.clone());
                tokio::spawn(async move {
                    barrier.wait().await;
                    list_due_among(&pool, Uuid::new_v4(), &ids).await.unwrap().len()
                })
            }).collect();
            for sweep in sweeps {
                sweep.await.unwrap();
            }
            assert_eq!(queue.leased().await.len(), 1, "round {round}: one slot, one lease");
        }
    }

    /// An intent that already holds its slot (its run is created, its lease ran out) is leased again whatever the slot count:
    /// the slot gate is for work not yet started, never for the work that owns the slot.
    #[tokio::test]
    async fn an_intent_that_already_owns_its_slot_is_leased_again_when_its_lease_ran_out() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None)]).await;
        sqlx::query("UPDATE managed_job_intent SET state = 'run_created', lease_expires_at = now() - interval '1 second' WHERE id = $1").bind(queue.ids[0]).execute(&pool).await.unwrap();

        let due: Vec<Uuid> = list_due_among(&pool, Uuid::new_v4(), &queue.ids).await.unwrap().into_iter().map(|intent| intent.id).collect();
        let relet: bool = due.contains(&queue.ids[0]) || sqlx::query_scalar("SELECT lease_expires_at > now() FROM managed_job_intent WHERE id = $1").bind(queue.ids[0]).fetch_one(&pool).await.unwrap();

        assert!(relet, "the intent that owns the profile's only slot must still be reconciled");
    }

    /// REQ-SCR-001: a never-started run older than the abandonment limit releases its managed profile slot.
    #[tokio::test]
    async fn an_abandoned_run_created_intent_does_not_hold_its_profile_slot() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None), (AgentTaskPriority::Normal, None)]).await;
        let run_id = Uuid::new_v4();
        PostgresAgentRunRepository::new(pool.clone())
            .create(NewAgentRun {
                id: run_id,
                repo_id: queue.repo_id,
                system_id: None,
                spec_change_id: None,
                agent_task_id: Some(queue.tasks[0]),
                repository_change_id: None,
                parent_run_id: None,
                subject: "controller".into(),
                token_kind: "agent".into(),
                harness: "managed".into(),
                provider: None,
                model_id: None,
                profile_id: Some(queue.profile.clone()),
                profile_version: Some(1),
                deployment_id: None,
                deployment_catalog_entity_id: None,
                deployment_version: None,
                model_secret_store: None,
                model_secret_name: None,
                model_secret_version: None,
            })
            .await
            .unwrap();
        sqlx::query("UPDATE agent_run SET created_at = now() - interval '25 hours' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET state = 'run_created', run_id = $2 WHERE id = $1")
            .bind(queue.ids[0]).bind(run_id).execute(&pool).await.unwrap();

        let waiting = queue.sweep_and_leased().await;

        assert!(waiting.contains(&queue.ids[1]), "the abandoned run no longer owns the only profile slot: {waiting:?}");
    }

    /// REQ-STS-003 (live run 4.1): the attempts of a chain after the first run under the retry's own run, and the intent still
    /// names the first run, which has ended. The chain keeps the profile's only slot until the retry's run ends: three attempts ran
    /// at once on a one-slot profile before.
    #[tokio::test]
    async fn a_retry_attempt_keeps_the_slot_of_its_chain_until_its_run_ends() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None), (AgentTaskPriority::Normal, None)]).await;
        let runs = PostgresAgentRunRepository::new(pool.clone());
        let new_run = |id: Uuid, parent: Option<Uuid>, task: Uuid| NewAgentRun {
            id, repo_id: queue.repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task), repository_change_id: None,
            parent_run_id: parent, subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(), provider: None,
            model_id: None, profile_id: Some(queue.profile.clone()), profile_version: Some(1), deployment_id: None,
            deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        let (first_run, retry_run) = (Uuid::new_v4(), Uuid::new_v4());
        runs.create(new_run(first_run, None, queue.tasks[0])).await.unwrap();
        runs.transition(first_run, "controller", AgentRunStatus::Failed, Some("first attempt failed"), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
        // Long ended: only the retry's run is what could hold the slot here.
        sqlx::query("UPDATE agent_run SET finished_at = now() - interval '1 minute' WHERE id = $1").bind(first_run).execute(&pool).await.unwrap();
        runs.create(new_run(retry_run, Some(first_run), queue.tasks[0])).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET state = 'job_created', run_id = $2 WHERE id = $1").bind(queue.ids[0]).bind(first_run).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO managed_job_retry (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version,
                                           state, root_profile_id, root_profile_version)
             VALUES ($1, $2, $3, 2, $4, $5, $6, $7, 1, 'job_created', $7, 1)",
        ).bind(queue.ids[0]).bind(queue.repo_id.as_uuid()).bind(queue.tasks[0]).bind(first_run).bind(retry_run).bind(format!("retry-{retry_run}")).bind(&queue.profile)
            .execute(&pool).await.unwrap();

        let waiting = queue.sweep_and_leased().await;
        assert!(!waiting.contains(&queue.ids[1]), "the next task must wait while the retry of the first runs: {waiting:?}");

        runs.transition(retry_run, "controller", AgentRunStatus::Failed, Some("retry failed"), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
        sqlx::query("UPDATE agent_run SET finished_at = now() - interval '1 minute' WHERE id = $1").bind(retry_run).execute(&pool).await.unwrap();
        let after = queue.sweep_and_leased().await;
        assert!(after.contains(&queue.ids[1]), "the slot is free once the retry's run has ended: {after:?}");
    }

    /// REQ-STS-003 (live run 4.1, third run): a run that has just ended may be followed by a retry of its chain, which the controller
    /// reserves a moment later. In that moment the slot must not go to the next task: two seconds after the first run ended, the next
    /// task took it and both ran at once. The slot is held for 30 seconds after the end, for the intent's run and for a retry's alike.
    #[tokio::test]
    async fn a_slot_is_held_for_a_moment_after_the_run_that_owned_it_ended() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None), (AgentTaskPriority::Normal, None)]).await;
        let runs = PostgresAgentRunRepository::new(pool.clone());
        let run_id = Uuid::new_v4();
        runs.create(NewAgentRun {
            id: run_id, repo_id: queue.repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(queue.tasks[0]), repository_change_id: None,
            parent_run_id: None, subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(), provider: None,
            model_id: None, profile_id: Some(queue.profile.clone()), profile_version: Some(1), deployment_id: None,
            deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        runs.transition(run_id, "controller", AgentRunStatus::Failed, Some("failed"), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET state = 'job_created', run_id = $2 WHERE id = $1").bind(queue.ids[0]).bind(run_id).execute(&pool).await.unwrap();

        let just_ended = queue.sweep_and_leased().await;
        assert!(!just_ended.contains(&queue.ids[1]), "the slot is still the first chain's a moment after its run ended: {just_ended:?}");

        sqlx::query("UPDATE agent_run SET finished_at = now() - interval '1 minute' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        let later = queue.sweep_and_leased().await;
        assert!(later.contains(&queue.ids[1]), "the slot is free once the moment has passed: {later:?}");
    }

    /// REQ-STS-003 over the direct lease: a controller asking for the lease of an intent that is not first in its queue is
    /// refused and told why; the first one gets it. A lease before the start time is refused and told so.
    #[tokio::test]
    async fn the_direct_lease_does_not_jump_the_queue_or_the_start_time() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None), (AgentTaskPriority::Normal, None), (AgentTaskPriority::Normal, Some(3600))]).await;
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Sts Lease", common::OrgSlug::new(format!("sts_lease_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(queue.repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let basic = crate::tests::authenticated_as(&pool, "alice").await;
        let app = crate::build_app(state.clone());
        let lease = |id: Uuid| {
            let (app, basic, repo_id) = (app.clone(), basic.clone(), queue.repo_id);
            async move {
                let request = Request::builder().method("POST").uri(format!("/repos/{repo_id}/managed-job-intents/{id}/lease"))
                    .header("authorization", basic).header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"lease_owner": Uuid::new_v4()}).to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                (status, String::from_utf8_lossy(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).to_string())
            }
        };

        let (second_status, second_body) = lease(queue.ids[1]).await;
        let (early_status, early_body) = lease(queue.ids[2]).await;

        // Another test's sweep may have given the first intent its slot already; either way the second one must not hold it.
        assert_eq!(second_status, StatusCode::CONFLICT, "the second in the queue must wait: {second_body}");
        assert!(second_body.contains("queue") || second_body.contains("slot"), "the refusal says why: {second_body}");
        assert_eq!(early_status, StatusCode::CONFLICT, "an intent before its start time is refused: {early_body}");
        assert!(early_body.contains("start"), "the refusal names the start time: {early_body}");
        let (first_status, first_body) = lease(queue.ids[0]).await;
        assert!(first_status.is_success() || first_body.contains("already leased"), "the first in the queue gets the slot: {first_status} {first_body}");
    }

    /// REQ-STS-003: every lease -- the sweep and the direct lease alike -- is given under the lease lock, so that a lease counts the
    /// free slots only after the previous one has committed. Row locks alone do not do it: two sweeps whose snapshots differ (a more
    /// urgent task appeared between them) pick different intents for the same single slot. The test holds the lock the way a
    /// running lease does and requires the real functions to wait for it, then to go on once it is released.
    #[tokio::test]
    async fn a_lease_waits_for_the_lease_lock_before_it_counts_the_slots() {
        use std::time::Duration;

        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None)]).await;
        let mut holder = pool.begin().await.unwrap();
        sqlx::query(LEASE_LOCK).execute(&mut *holder).await.unwrap();

        let sweep = {
            let (pool, ids) = (pool.clone(), queue.ids.clone());
            tokio::spawn(async move { list_due_among(&pool, Uuid::new_v4(), &ids).await.unwrap().len() })
        };
        let direct = {
            let (pool, id, repo_id) = (pool.clone(), queue.ids[0], queue.repo_id);
            tokio::spawn(async move { lease_one_intent(&pool, id, repo_id, Uuid::new_v4()).await.unwrap().is_some() })
        };
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!sweep.is_finished(), "the sweep must wait for the lease lock");
        assert!(!direct.is_finished(), "the direct lease must wait for the lease lock");
        assert!(queue.leased().await.is_empty(), "nothing is leased while the lock is held");

        holder.commit().await.unwrap();
        let (swept, directly) = (sweep.await.unwrap(), direct.await.unwrap());

        assert_eq!(swept + usize::from(directly), 1, "once the lock is free the one slot goes to exactly one of them");
    }

    // ---- scheduled-task-start 1.3: the pauses and the cancel hold the queue as well --------------------------------------------

    /// REQ-STS-004 / workbench D7: an intent whose execution is not `active` is not leased after its time has come or its slot is
    /// free, and is when the execution is active again. The execution was active when the intent was reserved (`reserve` checks
    /// that); it paused later, while the intent waited.
    #[tokio::test]
    async fn an_intent_of_a_paused_execution_is_not_leased_when_its_turn_comes() {
        let pool = test_support::ephemeral_db_pool().await;
        for status in ["pausing", "paused"] {
            let queue = queue(&pool, 5, &[(AgentTaskPriority::Normal, None)]).await;
            let execution = execution_for_task_without_race(&queue, 0, status).await;

            let leased = queue.sweep_and_leased().await;

            assert!(leased.is_empty(), "an execution that is {status} holds its intent back");
            sqlx::query("UPDATE product_process_execution SET status = 'active' WHERE id = $1").bind(execution).execute(&pool).await.unwrap();
            assert_eq!(queue.sweep_and_leased().await, vec![queue.ids[0]], "after resume the same intent is leased");
        }
    }

    /// The task is linked to its execution while the intent cannot be leased yet (its start time is ahead), so that no other
    /// test's sweep sees the intent before the execution does.
    async fn execution_for_task_without_race(queue: &Queue, index: usize, status: &str) -> Uuid {
        sqlx::query("UPDATE managed_job_intent SET start_not_before = now() + interval '1 hour' WHERE id = $1").bind(queue.ids[index]).execute(&queue.pool).await.unwrap();
        let execution = execution_for(&queue.pool, queue.repo_id, queue.tasks[index], status).await;
        sqlx::query("UPDATE managed_job_intent SET start_not_before = NULL WHERE id = $1").bind(queue.ids[index]).execute(&queue.pool).await.unwrap();
        execution
    }

    /// REQ-STS-005: cancelling a task ends the intent that waits for its time or its slot -- `pending` or `waiting_budget`. The
    /// next intent of the queue takes the slot, and the cancelled one is not leased when its time comes.
    #[tokio::test]
    async fn cancelling_a_task_ends_its_waiting_intent_and_frees_the_queue_for_the_next() {
        let pool = test_support::ephemeral_db_pool().await;
        for waiting_state in ["pending", "waiting_budget"] {
            let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, Some(3600)), (AgentTaskPriority::Normal, None)]).await;
            if waiting_state == "waiting_budget" {
                sqlx::query("UPDATE managed_job_intent SET state = 'waiting_budget', budget_retry_at = now() + interval '1 hour' WHERE id = $1").bind(queue.ids[0]).execute(&pool).await.unwrap();
            }

            PostgresAgentTaskRepository::new(pool.clone()).cancel(queue.tasks[0]).await.unwrap();

            let (state, error): (String, Option<String>) = sqlx::query_as("SELECT state, last_error FROM managed_job_intent WHERE id = $1").bind(queue.ids[0]).fetch_one(&pool).await.unwrap();
            assert_eq!(state, "blocked", "the {waiting_state} intent of a cancelled task ends: {error:?}");
            // Its time and its retry time come: still nothing for the cancelled task.
            sqlx::query("UPDATE managed_job_intent SET start_not_before = now() - interval '1 second', budget_retry_at = now() - interval '1 second' WHERE id = $1").bind(queue.ids[0]).execute(&pool).await.unwrap();
            let leased = queue.sweep_and_leased().await;
            assert!(!leased.contains(&queue.ids[0]), "a cancelled task's intent is not leased");
            assert_eq!(leased, vec![queue.ids[1]], "the one slot goes to the next intent of the queue");
        }
    }

    /// The same cancel through the product-process cancellation: its tasks go to `cancelled` by another route than
    /// `AgentTaskRepository::cancel`, and their waiting intents end as well.
    #[tokio::test]
    async fn confirming_a_cancellation_ends_the_waiting_intents_of_its_tasks() {
        let pool = test_support::ephemeral_db_pool().await;
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, Some(3600))]).await;
        let execution = execution_for_task_without_race(&queue, 0, "cancelling").await;
        sqlx::query("UPDATE managed_job_intent SET start_not_before = now() + interval '1 hour' WHERE id = $1").bind(queue.ids[0]).execute(&pool).await.unwrap();

        let confirmed = spec::SpecStore::new(pool.clone()).acknowledge_product_process_cancellation(queue.repo_id, execution, "controller").await.unwrap();

        assert!(confirmed, "an intent that only waits does not hold the cancellation");
        let state: String = sqlx::query_scalar("SELECT state FROM managed_job_intent WHERE id = $1").bind(queue.ids[0]).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "blocked", "the waiting intent of a cancelled execution's task ends");
    }

    /// Belt and braces: even when a task is cancelled by a route that does not end its intent, the lease is not given for it.
    #[tokio::test]
    async fn an_intent_of_a_cancelled_done_or_blocked_task_is_never_leased() {
        let pool = test_support::ephemeral_db_pool().await;
        for status in ["cancelled", "done", "blocked"] {
            let queue = queue(&pool, 5, &[(AgentTaskPriority::Normal, Some(3600))]).await;
            // A blocked row carries its reason: the schema refuses status='blocked' without one.
            sqlx::query("UPDATE agent_task SET status = $2, blocked_reason = CASE WHEN $2 = 'blocked' THEN 'decomposition' ELSE NULL END WHERE id = $1").bind(queue.tasks[0]).bind(status).execute(&pool).await.unwrap();
            sqlx::query("UPDATE managed_job_intent SET start_not_before = NULL WHERE id = $1").bind(queue.ids[0]).execute(&pool).await.unwrap();

            assert!(queue.sweep_and_leased().await.is_empty(), "a task that is {status} gets no lease");
        }
    }

    /// The gates above hold new work only. A Job that already ran -- even for a task that was cancelled meanwhile -- is still
    /// reconciled to its terminal state: the controller must be able to finish what it started.
    #[tokio::test]
    async fn the_gates_do_not_stop_the_reconciliation_of_work_that_already_ran() {
        let pool = test_support::ephemeral_db_pool().await;
        let (_repo_id, intent_id, _run_id) = fixture(&pool).await;
        sqlx::query("UPDATE agent_task SET status = 'cancelled' WHERE id = (SELECT task_id FROM managed_job_intent WHERE id = $1)").bind(intent_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET lease_owner = NULL, lease_expires_at = NULL WHERE id = $1").bind(intent_id).execute(&pool).await.unwrap();

        assert!(handed_out_within(&pool, intent_id, 10).await, "a finished job_created intent is reconciled whatever its task became");
    }

    // ---- scheduled-task-start 2.1: the start time and what a task waits for, in REST and MCP ------------------------------------

    /// A repository inside an organization where "alice" is an owner, and the app, so that a test can call the REST routes and the
    /// MCP tools as a person. Returns the authorization header for REST and the bearer token for MCP.
    async fn alice_app(pool: &PgPool, state: &crate::state::AppState, repo_id: RepoId) -> (axum::Router, String, String) {
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Sts Api", common::OrgSlug::new(format!("sts_api_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(pool).await.unwrap();
        crate::tests::bind_and_invalidate(state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let basic = crate::tests::authenticated_as(pool, "alice").await;
        let bearer = format!("Bearer {}", auth::pat::create(pool, "alice", "sts api", None).await.unwrap().token);
        (crate::build_app(state.clone()), basic, bearer)
    }

    async fn rest(app: &axum::Router, basic: &str, method: &str, uri: String, body: Option<serde_json::Value>) -> (StatusCode, serde_json::Value) {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let mut builder = Request::builder().method(method).uri(uri).header("authorization", basic);
        let payload = match body {
            Some(value) => { builder = builder.header("content-type", "application/json"); Body::from(value.to_string()) }
            None => Body::empty(),
        };
        let response = app.clone().oneshot(builder.body(payload).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).to_string())))
    }

    /// REQ-STS-001, REQ-STS-002: a task created with a start time carries it, cannot be claimed before it (the answer names the
    /// time), takes a new time or none while no run is under way and not while one is, and refuses a time beyond 30 days.
    /// The waiting intent follows the task's time at once, so clearing it makes the task due at the next sweep.
    #[tokio::test]
    async fn a_task_with_a_start_time_is_held_back_and_released_by_clearing_it() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id.as_uuid()).bind(format!("sts-api-{repo_id}")).bind(format!("/tmp/sts-api-{repo_id}")).execute(&pool).await.unwrap();
        let (app, basic, bearer) = alice_app(&pool, &state, repo_id).await;
        let session = crate::tests::mcp_initialize(&app).await;
        let in_hours = |hours: i64| (chrono::Utc::now() + chrono::Duration::hours(hours)).to_rfc3339();

        let (status, created) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks"), Some(serde_json::json!({"title": "at night", "start_not_before": in_hours(6)}))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let task_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        assert!(created["start_not_before"].is_string(), "the response carries the time: {created}");
        assert_eq!((created["dispatch_wait"]["kind"].as_str(), created["dispatch_wait"]["reason"].as_str()), (Some("scheduled"), Some("start_time")), "{created}");

        let (status, refused) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks/{task_id}/claim"), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert!(refused.as_str().is_some_and(|text| text.contains("may not start before")), "the refusal names the time: {refused}");

        let listed = crate::tests::mcp_call_tool(&app, &session, Some(&bearer), "list_open_tasks", serde_json::json!({"repo_id": repo_id.as_uuid()})).await;
        let mcp = listed["result"]["structuredContent"]["tasks"].as_array().unwrap().iter().find(|task| task["id"] == task_id.to_string()).cloned().expect("listed over MCP");
        assert!(mcp["start_not_before"].is_string() && mcp["dispatch_wait"]["kind"] == "scheduled", "MCP carries the time and the wait: {mcp}");
        let by_mcp = crate::tests::mcp_call_tool(&app, &session, Some(&bearer), "create_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "title": "by an agent", "start_not_before": in_hours(3)})).await;
        assert!(by_mcp["result"]["structuredContent"]["start_not_before"].is_string(), "an agent can queue a task for later: {by_mcp}");

        let (status, _) = rest(&app, &basic, "PATCH", format!("/repos/{repo_id}/tasks/{task_id}"), Some(serde_json::json!({"start_not_before": in_hours(24 * 40)}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "more than 30 days ahead is refused");
        let (status, moved) = rest(&app, &basic, "PATCH", format!("/repos/{repo_id}/tasks/{task_id}"), Some(serde_json::json!({"start_not_before": in_hours(2)}))).await;
        assert_eq!(status, StatusCode::OK, "{moved}");

        // The intent reserved for it takes the time, and follows the task when it changes.
        let (status, _) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/managed-job-intents"), Some(serde_json::json!({"dedup_key": "sts-api", "task_id": task_id, "profile_id": "p", "profile_version": 1, "max_concurrency": 3}))).await;
        assert!(status.is_success());
        let (status, cleared) = rest(&app, &basic, "PATCH", format!("/repos/{repo_id}/tasks/{task_id}"), Some(serde_json::json!({"start_not_before": null}))).await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        // With its time gone the task no longer waits for it; its reserved intent still waits for the next sweep, which the answer
        // calls "queued", never "scheduled".
        assert!(cleared.get("start_not_before").is_none(), "no time: {cleared}");
        assert_ne!(cleared["dispatch_wait"]["kind"].as_str(), Some("scheduled"), "{cleared}");
        let intent_time: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar("SELECT start_not_before FROM managed_job_intent WHERE task_id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert!(intent_time.is_none(), "clearing the task's time clears its intent's: it is due at the next sweep");

        // With a run under way the time cannot change, and nothing is changed.
        sqlx::query("UPDATE managed_job_intent SET state = 'run_created' WHERE task_id = $1").bind(task_id).execute(&pool).await.unwrap();
        let (status, busy) = rest(&app, &basic, "PATCH", format!("/repos/{repo_id}/tasks/{task_id}"), Some(serde_json::json!({"start_not_before": in_hours(5), "title": "must not apply"}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{busy}");
        let (title, time): (String, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as("SELECT title, start_not_before FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!((title.as_str(), time), ("at night", None), "a refused request changes nothing, the title included");
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked' WHERE task_id = $1").bind(task_id).execute(&pool).await.unwrap();

        let (status, claimed) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks/{task_id}/claim"), None).await;
        assert_eq!(status, StatusCode::OK, "with no time the task is claimable: {claimed}");
    }

    /// Two replicas of the controller reserve the same task at the same instant (the event and the sweep, or two sweeps): every
    /// request is answered with the one intent, none with a database error.
    #[tokio::test]
    async fn concurrent_reservations_of_one_task_all_get_the_one_intent() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id.as_uuid()).bind(format!("sts-race-{repo_id}")).bind(format!("/tmp/sts-race-{repo_id}")).execute(&pool).await.unwrap();
        let (app, basic, _bearer) = alice_app(&pool, &state, repo_id).await;
        for round in 0..10 {
            let (status, created) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks"), Some(serde_json::json!({"title": format!("race {round}")}))).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let task_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
            let key = format!("managed:{repo_id}:{task_id}");
            let body = serde_json::json!({"dedup_key": key, "task_id": task_id, "profile_id": "p", "profile_version": 1, "max_concurrency": 1});
            let answers = futures::future::join_all((0..4).map(|_| rest(&app, &basic, "POST", format!("/repos/{repo_id}/managed-job-intents"), Some(body.clone())))).await;
            for (status, answer) in &answers {
                assert!(status.is_success(), "a concurrent reservation is answered with the intent, not an error: {status} {answer}");
            }
            let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM managed_job_intent WHERE task_id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
            assert_eq!(rows, 1, "one intent for the task");
        }
    }

    /// reopen-operation-key-collision: the operation key is the reconciliation boundary with Kubernetes, and a completed
    /// Job of an older generation keeps its key in the cluster forever. When a cancelled task returns to the queue, the
    /// freed dedup key must not hand the new reservation an operation key an older generation already spent -- the
    /// controller would find the completed Job, record `job_confirmed` and create nothing (seen live: a reopened task's
    /// run stayed `created` with `started_at` null). The fresh reservation derives its attempt from everything this task
    /// ever ran -- the returned intent rows AND the finished chain's retries -- so the new key clears both; and the
    /// existing-row reuse path clears the chain's retries too, or it would hand back the very key the chain's own retry
    /// Job still carries.
    #[tokio::test]
    async fn a_returned_task_reserves_an_operation_key_no_older_generation_used() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("reopen-key-{repo_id}")).bind(format!("/tmp/reopen-key-{repo_id}")).execute(&pool).await.unwrap();
        let (app, basic, _bearer) = alice_app(&pool, &state, repo_id).await;
        let new_task = |title: &'static str| {
            let (app, basic, repo_id) = (app.clone(), basic.clone(), repo_id);
            async move {
                let (status, created) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks"), Some(serde_json::json!({"title": title}))).await;
                assert_eq!(status, StatusCode::CREATED, "{created}");
                created["id"].as_str().unwrap().parse::<Uuid>().unwrap()
            }
        };
        let reserve = |task_id: Uuid, key: String| {
            let (app, basic, repo_id) = (app.clone(), basic.clone(), repo_id);
            async move {
                rest(&app, &basic, "POST", format!("/repos/{repo_id}/managed-job-intents"), Some(serde_json::json!({
                    "dedup_key": key, "task_id": task_id, "profile_id": "p", "profile_version": 1, "max_concurrency": 1
                }))).await
            }
        };
        let completed_run = |task_id: Uuid| {
            let pool = pool.clone();
            let repo_id = repo_id.as_uuid();
            async move {
                sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status) VALUES (gen_random_uuid(), $1, $2, 'controller', 'agent', 'managed', 'completed')")
                    .bind(repo_id).bind(task_id).execute(&pool).await.unwrap();
                sqlx::query_scalar::<_, Uuid>("SELECT id FROM agent_run WHERE repo_id = $1 AND agent_task_id = $2 ORDER BY created_at DESC LIMIT 1")
                    .bind(repo_id).bind(task_id).fetch_one(&pool).await.unwrap()
            }
        };
        let close_intent = |task_id: Uuid, run_id: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE managed_job_intent SET run_id = $2, state = 'blocked' WHERE task_id = $1")
                    .bind(task_id).bind(run_id).execute(&pool).await.unwrap();
            }
        };
        let retry_of = |intent_id: Uuid, task_id: Uuid, attempt: i32, parent_run_id: Uuid, key: String| {
            let pool = pool.clone();
            let repo_id = repo_id.as_uuid();
            async move {
                let child = Uuid::new_v4();
                sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status) VALUES ($1, $2, $3, 'controller', 'agent', 'managed', 'completed')")
                    .bind(child).bind(repo_id).bind(task_id).execute(&pool).await.unwrap();
                sqlx::query(
                    "INSERT INTO managed_job_retry (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version, root_profile_id, root_profile_version, state)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, 'p', 1, 'p', 1, 'exhausted')",
                ).bind(intent_id).bind(repo_id).bind(task_id).bind(attempt).bind(parent_run_id).bind(child).bind(key).execute(&pool).await.unwrap();
            }
        };
        let move_task = |task_id: Uuid| {
            let (app, basic, repo_id) = (app.clone(), basic.clone(), repo_id);
            async move {
                let (status, moved) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks/{task_id}/cancel"), Some(serde_json::json!({}))).await;
                assert_eq!(status, StatusCode::OK, "{moved}");
                let (status, back) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks/{task_id}/reopen"), Some(serde_json::json!({}))).await;
                assert_eq!(status, StatusCode::OK, "the task returns to the queue: {back}");
                assert_eq!(back["status"], "open", "{back}");
            }
        };

        // The incident at its minimum: one completed generation under the base key, then the task is returned.
        let first = new_task("returned after one run").await;
        let base = format!("managed:{repo_id}:{first}");
        let (status, intent) = reserve(first, base.clone()).await;
        assert!(status.is_success(), "{intent}");
        assert_eq!((intent["operation_key"].as_str(), intent["attempt"].as_i64()), (Some(base.as_str()), Some(1)), "the first generation keeps the historical base key: {intent}");
        let run = completed_run(first).await;
        close_intent(first, run).await;
        move_task(first).await;
        let (status, again) = reserve(first, base.clone()).await;
        assert!(status.is_success(), "{again}");
        assert_eq!(again["operation_key"].as_str(), Some(format!("{base}:attempt-2").as_str()), "the returned task's new reservation is a NEW operation key, not the base key its completed Job still carries in the cluster: {again}");
        assert_eq!(again["attempt"].as_i64(), Some(2), "{again}");
        let (status, same) = reserve(first, base.clone()).await;
        assert!((status.is_success() && same["id"] == again["id"] && same["operation_key"] == again["operation_key"]), "an idempotent re-reservation returns the same row without another bump: {same}");

        // The freed key must clear the chain's retries as well: a retry Job keeps its own :attempt-N key in the cluster.
        let second = new_task("returned after a retried chain").await;
        let chain = format!("managed:{repo_id}:{second}");
        let (status, intent) = reserve(second, chain.clone()).await;
        assert!(status.is_success() && intent["operation_key"] == chain.as_str(), "{intent}");
        let intent_id: Uuid = intent["id"].as_str().unwrap().parse().unwrap();
        let parent = completed_run(second).await;
        close_intent(second, parent).await;
        retry_of(intent_id, second, 2, parent, format!("{chain}:attempt-2")).await;
        retry_of(intent_id, second, 3, parent, format!("{chain}:attempt-3")).await;
        move_task(second).await;
        let (status, next) = reserve(second, chain.clone()).await;
        assert!(status.is_success(), "{next}");
        assert_eq!(next["operation_key"].as_str(), Some(format!("{chain}:attempt-4").as_str()), "the new reservation clears every key the chain spent, including its retries' :attempt-2 and :attempt-3: {next}");

        // The reuse path (the row was never returned) must clear the chain's retries too.
        let third = new_task("requeued after a retried chain").await;
        let kept = format!("managed:{repo_id}:{third}");
        let (status, intent) = reserve(third, kept.clone()).await;
        assert!(status.is_success() && intent["operation_key"] == kept.as_str(), "{intent}");
        let intent_id: Uuid = intent["id"].as_str().unwrap().parse().unwrap();
        let parent = completed_run(third).await;
        close_intent(third, parent).await;
        retry_of(intent_id, third, 2, parent, format!("{kept}:attempt-2")).await;
        retry_of(intent_id, third, 3, parent, format!("{kept}:attempt-3")).await;
        let (status, reused) = reserve(third, kept.clone()).await;
        assert!(status.is_success(), "{reused}");
        assert_eq!(reused["operation_key"].as_str(), Some(format!("{kept}:attempt-4").as_str()), "a requeued task's existing row takes the next attempt beyond its chain's retries, not the key the chain's own retry Job still carries: {reused}");
        assert_eq!((reused["attempt"].as_i64(), reused["state"].as_str(), reused["run_id"].is_null()), (Some(4), Some("pending"), true), "the reused row resets to a fresh pending attempt: {reused}");
    }

    /// The sweep offers only the tasks of repositories the caller may write: the controller writes the evaluation and the intent
    /// of each, and a task it can never write was offered (and refused with 403) on every tick.
    #[tokio::test]
    async fn the_sweep_offers_only_tasks_of_repositories_the_caller_may_write() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let mut repos = Vec::new();
        for label in ["mine", "foreign", "readonly"] {
            let repo_id = RepoId::generate();
            sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id.as_uuid()).bind(format!("sts-acl-{label}-{repo_id}")).bind(format!("/tmp/sts-acl-{label}-{repo_id}")).execute(&pool).await.unwrap();
            repos.push(repo_id);
        }
        let (mine, foreign, readonly) = (repos[0], repos[1], repos[2]);
        // Alice owns the organization of the first repository only.
        let (_app, basic, _bearer) = alice_app(&pool, &state, mine).await;
        // The second repository belongs to an organization alice has no role in.
        let other_org = common::OrgId::generate();
        state.organizations.create_organization(other_org, None, "Sts Foreign", common::OrgSlug::new(format!("sts_foreign_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(foreign.as_uuid()).bind(other_org.as_uuid()).execute(&pool).await.unwrap();
        // The third one belongs to an organization where alice may only read.
        let reader_org = common::OrgId::generate();
        state.organizations.create_organization(reader_org, None, "Sts Reader", common::OrgSlug::new(format!("sts_reader_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(readonly.as_uuid()).bind(reader_org.as_uuid()).execute(&pool).await.unwrap();
        crate::tests::bind_and_invalidate(&state, reader_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let tags = vec!["coding".to_owned()];
        let readonly_task = tasks.create(Uuid::new_v4(), readonly, "readonly", "", AgentTaskPriority::Normal, "alice", None, None, &tags).await.unwrap().id;
        let mine_task = tasks.create(Uuid::new_v4(), mine, "mine", "", AgentTaskPriority::Normal, "alice", None, None, &tags).await.unwrap().id;
        let foreign_task = tasks.create(Uuid::new_v4(), foreign, "foreign", "", AgentTaskPriority::Normal, "alice", None, None, &tags).await.unwrap().id;
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("authorization", basic.parse().unwrap());
        let claims = crate::authn::authenticate(&state, &headers).await.map_err(|_| ()).expect("alice authenticates");

        let offered: Vec<Uuid> = offered_tasks(&state, &claims, 0).await.unwrap().into_iter().map(|task| task.task_id).collect();

        assert!(offered.contains(&mine_task), "a task of a repository the caller may write is offered: {offered:?}");
        assert!(!offered.contains(&foreign_task), "a task of a repository it may not write is not: {offered:?}");
        assert!(!offered.contains(&readonly_task), "reading is not enough, the controller writes: {offered:?}");
    }

    /// REQ-STS-002: clearing a task's start time ("run now") makes its waiting intent due at the very next sweep, and a direct lease
    /// stops being refused for the time. The sweep reads the field again every time; it keeps no memory of the old time.
    #[tokio::test]
    async fn clearing_the_start_time_makes_the_waiting_intent_due_at_the_next_sweep() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id.as_uuid()).bind(format!("sts-now-{repo_id}")).bind(format!("/tmp/sts-now-{repo_id}")).execute(&pool).await.unwrap();
        let (app, basic, _bearer) = alice_app(&pool, &state, repo_id).await;
        let profile = format!("sts-now-{}", Uuid::new_v4().simple());
        let tomorrow = (chrono::Utc::now() + chrono::Duration::hours(20)).to_rfc3339();

        let (status, created) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/tasks"), Some(serde_json::json!({"title": "tonight", "start_not_before": tomorrow}))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let task_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        let (status, intent) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/managed-job-intents"), Some(serde_json::json!({"dedup_key": format!("now-{task_id}"), "task_id": task_id, "profile_id": profile, "profile_version": 1, "max_concurrency": 2}))).await;
        assert!(status.is_success(), "{intent}");
        let intent_id: Uuid = intent["id"].as_str().unwrap().parse().unwrap();
        let leased = || async { sqlx::query_scalar::<_, bool>("SELECT lease_expires_at > now() FROM managed_job_intent WHERE id = $1").bind(intent_id).fetch_one(&pool).await.unwrap_or(false) };

        list_due_among(&pool, Uuid::new_v4(), &[intent_id]).await.unwrap();
        assert!(!leased().await, "a sweep before its time leases nothing");
        let (status, refused) = rest(&app, &basic, "POST", format!("/repos/{repo_id}/managed-job-intents/{intent_id}/lease"), Some(serde_json::json!({"lease_owner": Uuid::new_v4()}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");

        let (status, cleared) = rest(&app, &basic, "PATCH", format!("/repos/{repo_id}/tasks/{task_id}"), Some(serde_json::json!({"start_not_before": null}))).await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        list_due_among(&pool, Uuid::new_v4(), &[intent_id]).await.unwrap();
        assert!(leased().await, "the next sweep after clearing the time leases the intent");
    }

    /// REQ-STS-005: an open task whose time has come says why it still waits -- its profile has no slot, its deployment's limit is
    /// shut, its execution is paused -- and a task that waits for nothing says nothing.
    #[tokio::test]
    async fn an_open_task_says_what_it_waits_for_and_a_task_that_waits_for_nothing_says_nothing() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::tests::test_state_real_db(root.path()).await;
        let pool = state.db_pool.clone();
        let queue = queue(&pool, 1, &[(AgentTaskPriority::Normal, None), (AgentTaskPriority::Normal, None)]).await;
        let (app, basic, _bearer) = alice_app(&pool, &state, queue.repo_id).await;
        let wait_of = |task_id: Uuid| {
            let (app, basic, repo_id) = (app.clone(), basic.clone(), queue.repo_id);
            async move { rest(&app, &basic, "GET", format!("/repos/{repo_id}/tasks/{task_id}"), None).await.1 }
        };

        let leased = queue.sweep_and_leased().await;
        assert_eq!(leased, vec![queue.ids[0]], "the first of the queue holds the only slot");
        let first = wait_of(queue.tasks[0]).await;
        let second = wait_of(queue.tasks[1]).await;
        assert!(first.get("dispatch_wait").is_none(), "the task being dispatched waits for nothing: {first}");
        assert_eq!((second["dispatch_wait"]["kind"].as_str(), second["dispatch_wait"]["reason"].as_str()), (Some("queued"), Some("profile_slot")), "{second}");

        let deployment = Uuid::new_v4();
        sqlx::query("INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source) VALUES ($1, now() + interval '1 hour', 'provider_header')").bind(deployment).execute(&pool).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = $2 WHERE id = $1").bind(queue.ids[1]).bind(deployment).execute(&pool).await.unwrap();
        let paused = wait_of(queue.tasks[1]).await;
        assert_eq!((paused["dispatch_wait"]["reason"].as_str(), paused["dispatch_wait"]["until"].is_string()), (Some("deployment_paused"), true), "{paused}");

        sqlx::query("UPDATE managed_job_intent SET deployment_catalog_entity_id = NULL WHERE id = $1").bind(queue.ids[1]).execute(&pool).await.unwrap();
        execution_for(&pool, queue.repo_id, queue.tasks[1], "paused").await;
        let held = wait_of(queue.tasks[1]).await;
        assert_eq!(held["dispatch_wait"]["reason"].as_str(), Some("execution_paused"), "{held}");
    }

    #[tokio::test]
    async fn active_time_budget_counts_run_time_but_excludes_retry_wait() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        sqlx::query(
            "UPDATE agent_run SET started_at = now() - interval '1 day',
                                  finished_at = now() - interval '1 day' + interval '3 seconds'
              WHERE id = $1",
        )
        .bind(root_run)
        .execute(&pool)
        .await
        .unwrap();
        classify_root(&pool, root_run, "provider_unavailable").await;

        let first = reserve_retry_paused_with_active_time(
            &pool, repo_id, intent_id, root_run, 3, 0, None, false, 300, 172_800, Some(10),
        )
        .await
        .unwrap();
        assert_eq!(first.decision, "retry_reserved");
        let first_retry = first.retry.unwrap();
        assert_eq!(first_retry.active_time_remaining_seconds, Some(7), "the root run spends 3 of 10 seconds");
        let waiting: bool = sqlx::query_scalar("SELECT not_before > now() FROM managed_job_retry WHERE id = $1")
            .bind(first_retry.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(waiting, "provider backoff is scheduled");
        sqlx::query("UPDATE managed_job_retry SET created_at = now() - interval '1 day', not_before = now() - interval '1 second' WHERE id = $1")
            .bind(first_retry.id)
            .execute(&pool)
            .await
            .unwrap();

        fail_reserved_child(&pool, repo_id, intent_id, &first_retry, "test_failed").await;
        sqlx::query(
            "UPDATE agent_run SET started_at = now() - interval '10 seconds',
                                  finished_at = now() - interval '6 seconds'
              WHERE id = $1",
        )
        .bind(first_retry.child_run_id)
        .execute(&pool)
        .await
        .unwrap();
        let second = reserve_retry_paused_with_active_time(
            &pool, repo_id, intent_id, first_retry.child_run_id, 3, 0, None, false, 300, 172_800, Some(10),
        )
        .await
        .unwrap();
        assert_eq!(second.decision, "retry_reserved");
        assert_eq!(second.retry.unwrap().active_time_remaining_seconds, Some(3), "the 4-second retry run spends from the same cumulative budget; the long wait did not");
    }

    #[tokio::test]
    async fn active_time_unknown_timestamps_stop_retry_durably() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        sqlx::query("UPDATE agent_run SET started_at = NULL WHERE id = $1")
            .bind(root_run)
            .execute(&pool)
            .await
            .unwrap();

        let stopped = reserve_retry_paused_with_active_time(
            &pool, repo_id, intent_id, root_run, 3, 0, None, false, 300, 172_800, Some(10),
        )
        .await
        .unwrap();
        assert_eq!(stopped.decision, "exhausted");
        assert!(stopped.retry.is_none(), "unknown duration is not treated as zero");
        let (state, last_error): (String, String) = sqlx::query_as(
            "SELECT state, last_error FROM managed_job_intent WHERE id = $1",
        )
        .bind(intent_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, "blocked");
        assert!(last_error.contains("unknown"), "{last_error}");
    }

    #[tokio::test]
    async fn active_time_budget_exhaustion_does_not_reserve_another_attempt() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, intent_id, root_run) = fixture(&pool).await;
        sqlx::query(
            "UPDATE agent_run SET started_at = now() - interval '10 seconds', finished_at = now() WHERE id = $1",
        )
        .bind(root_run)
        .execute(&pool)
        .await
        .unwrap();

        let stopped = reserve_retry_paused_with_active_time(
            &pool, repo_id, intent_id, root_run, 3, 0, None, false, 300, 172_800, Some(10),
        )
        .await
        .unwrap();
        assert_eq!(stopped.decision, "exhausted");
        assert!(stopped.retry.is_none());
        let last_error: String = sqlx::query_scalar("SELECT last_error FROM managed_job_intent WHERE id = $1")
            .bind(intent_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(last_error.contains("10s used of 10s"), "{last_error}");
    }
}
