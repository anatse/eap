//! Human initiated stop-and-requeue for managed task executions.
//!
//! The request is durable before the controller looks up or cancels its Job.
//! An active row also fences dispatch/retry endpoints until the controller
//! confirms the old operation is absent.

use crate::{agent_runs, authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use common::{Error, RepoId};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct RecoveryRequest {
    pub expected_revision: i64,
    pub run_id: Uuid,
    pub idempotency_key: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct RecoveryStatusRequest {
    pub status: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct RecoveryWork {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub task_id: Uuid,
    pub run_id: Uuid,
    pub operation_key: String,
    pub expected_revision: i64,
    pub attempt_generation: i64,
    pub idempotency_key: String,
    pub requester: String,
    pub reason: String,
    pub status: String,
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "managed task recovery failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize_write(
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

fn valid_controller_credential(headers: &HeaderMap) -> bool {
    let Ok(expected) = std::env::var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL") else {
        return false;
    };
    if expected.len() < 32 {
        return false;
    }
    let supplied = headers
        .get("x-managed-agent-controller-credential")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    constant_time_secret_eq(expected.as_bytes(), supplied.as_bytes())
}

fn constant_time_secret_eq(expected: &[u8], supplied: &[u8]) -> bool {
    let mut difference = expected.len() ^ supplied.len();
    for index in 0..expected.len().max(supplied.len()) {
        difference |= usize::from(
            expected.get(index).copied().unwrap_or(0) ^ supplied.get(index).copied().unwrap_or(0),
        );
    }
    difference == 0
}

pub async fn request_recovery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, task)): Path<(Uuid, Uuid)>,
    Json(request): Json<RecoveryRequest>,
) -> Response {
    let repo_id = RepoId::new(repo);
    let claims = match authorize_write(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if agent_runs::token_kind(&state, &headers).await == "agent" {
        return (
            StatusCode::FORBIDDEN,
            "only a person may stop and requeue a managed task",
        )
            .into_response();
    }
    if request.expected_revision <= 0
        || request.idempotency_key.trim().is_empty()
        || request.reason.trim().is_empty()
        || request.reason.len() > 2_000
    {
        return error_response(Error::InvalidInput(
            "expected_revision, idempotency_key, and a reason up to 2000 bytes are required".into(),
        ));
    }
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return error_response(Error::Other(e.to_string())),
    };
    let task_row = sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT status, revision, attempt_generation FROM agent_task WHERE id = $1 AND repo_id = $2 FOR UPDATE",
    ).bind(task).bind(repo).fetch_optional(&mut *tx).await;
    let Some((task_status, revision, generation)) = (match task_row {
        Ok(row) => row,
        Err(e) => return error_response(Error::Other(e.to_string())),
    }) else {
        return error_response(Error::NotFound(format!("agent task {task}")));
    };
    if let Ok(Some(existing)) = sqlx::query_as::<_, RecoveryWork>(
        "SELECT id, repo_id, task_id, run_id, operation_key, expected_revision, attempt_generation, idempotency_key, requester, reason, status
           FROM managed_task_recovery WHERE task_id = $1 AND idempotency_key = $2",
    ).bind(task).bind(request.idempotency_key.trim()).fetch_optional(&mut *tx).await {
        let _ = tx.commit().await;
        return (StatusCode::ACCEPTED, Json(existing)).into_response();
    }
    if revision != request.expected_revision {
        return error_response(Error::Conflict(format!(
            "task revision changed: expected {}, current {revision}",
            request.expected_revision
        )));
    }
    if task_status != "in_progress" {
        return error_response(Error::Conflict(format!(
            "task is {task_status}; managed recovery requires an active attempt"
        )));
    }
    let operation_key: Option<String> = match sqlx::query_scalar(
        "SELECT COALESCE(intent.operation_key, retry.operation_key)
           FROM agent_run run
           LEFT JOIN managed_job_intent intent ON intent.run_id = run.id
           LEFT JOIN managed_job_retry retry ON retry.child_run_id = run.id
          WHERE run.id = $1 AND run.repo_id = $2 AND run.agent_task_id = $3 AND run.status NOT IN ('completed', 'failed', 'cancelled')
          FOR UPDATE OF run",
    ).bind(request.run_id).bind(repo).bind(task).fetch_optional(&mut *tx).await {
        Ok(value) => value,
        Err(e) => return error_response(Error::Other(e.to_string())),
    };
    let Some(operation_key) = operation_key else {
        return error_response(Error::Conflict(
            "run is not an active managed operation of this task".into(),
        ));
    };
    let inserted = sqlx::query_as::<_, RecoveryWork>(
        "INSERT INTO managed_task_recovery (repo_id, task_id, run_id, operation_key, expected_revision, attempt_generation, idempotency_key, requester, reason)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id, repo_id, task_id, run_id, operation_key, expected_revision, attempt_generation, idempotency_key, requester, reason, status",
    ).bind(repo).bind(task).bind(request.run_id).bind(operation_key).bind(revision).bind(generation)
      .bind(request.idempotency_key.trim()).bind(&claims.subject).bind(request.reason.trim())
      .fetch_one(&mut *tx).await;
    let recovery = match inserted {
        Ok(row) => row,
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("23505") => {
            return error_response(Error::Conflict(
                "another recovery is already active for this task".into(),
            ));
        }
        Err(e) => return error_response(Error::Other(e.to_string())),
    };
    if let Err(e) = sqlx::query("SELECT agent_task_event_add($1, 'recovery_requested', $2, $3, $4)")
        .bind(task).bind(request.run_id).bind(&claims.subject)
        .bind(serde_json::json!({"recovery_id": recovery.id, "operation_key": recovery.operation_key, "attempt_generation": generation, "reason": request.reason.trim()}))
        .execute(&mut *tx).await { return error_response(Error::Other(e.to_string())); }
    let grant_id: Option<Uuid> =
        match sqlx::query_scalar("SELECT grant_id FROM agent_run WHERE id = $1")
            .bind(request.run_id)
            .fetch_one(&mut *tx)
            .await
        {
            Ok(value) => value,
            Err(e) => return error_response(Error::Other(e.to_string())),
        };
    if let Some(grant_id) = grant_id {
        if let Err(e) = sqlx::query("UPDATE personal_access_token SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL").bind(grant_id).execute(&mut *tx).await {
            return error_response(Error::Other(e.to_string()));
        }
        if let Err(e) = sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, agent_run_id) VALUES ($1, $2, 'human', 'revoke_agent_run_grant', $3, $4)")
            .bind(repo).bind(&claims.subject).bind(grant_id.to_string()).bind(request.run_id).execute(&mut *tx).await {
            return error_response(Error::Other(e.to_string()));
        }
    }
    // Waiting/reserved retries cannot dispatch after this recovery intent.
    if let Err(e) = sqlx::query("UPDATE managed_job_retry SET state = 'cancelled', updated_at = now() WHERE task_id = $1 AND state IN ('reserved', 'run_created')").bind(task).execute(&mut *tx).await {
        return error_response(Error::Other(e.to_string()));
    }
    if let Err(e) = tx.commit().await {
        return error_response(Error::Other(e.to_string()));
    }
    (StatusCode::ACCEPTED, Json(recovery)).into_response()
}

pub async fn list_due(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !valid_controller_credential(&headers) {
        return (StatusCode::FORBIDDEN, "controller credential required").into_response();
    }
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match sqlx::query_as::<_, RecoveryWork>(
        "SELECT recovery.id, recovery.repo_id, recovery.task_id, recovery.run_id, recovery.operation_key,
                recovery.expected_revision, recovery.attempt_generation, recovery.idempotency_key, recovery.requester, recovery.reason, recovery.status
           FROM managed_task_recovery recovery
          WHERE recovery.status IN ('requested', 'stopping', 'unknown')
            AND NOT EXISTS (SELECT 1 FROM managed_job_intent intent
                             WHERE intent.operation_key = recovery.operation_key
                               AND intent.lease_expires_at > now())
          ORDER BY recovery.created_at, recovery.id LIMIT 100",
    ).fetch_all(&state.db_pool).await {
        Ok(rows) => Json(rows).into_response(), Err(e) => error_response(Error::Other(e.to_string())),
    }
}

pub async fn set_recovery_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, task, recovery_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(request): Json<RecoveryStatusRequest>,
) -> Response {
    let repo_id = RepoId::new(repo);
    if !valid_controller_credential(&headers) {
        return (StatusCode::FORBIDDEN, "controller credential required").into_response();
    }
    if let Err(response) = authorize_write(&state, &headers, repo_id).await {
        return response;
    }
    if !matches!(request.status.as_str(), "stopping" | "unknown") {
        return error_response(Error::InvalidInput(
            "recovery status must be stopping or unknown".into(),
        ));
    }
    match sqlx::query_as::<_, RecoveryWork>(
        "UPDATE managed_task_recovery SET status = $4, updated_at = now()
          WHERE id = $1 AND repo_id = $2 AND task_id = $3 AND status IN ('requested', 'stopping', 'unknown')
          RETURNING id, repo_id, task_id, run_id, operation_key, expected_revision, attempt_generation, idempotency_key, requester, reason, status",
    ).bind(recovery_id).bind(repo).bind(task).bind(request.status).fetch_optional(&state.db_pool).await {
        Ok(Some(row)) => Json(row).into_response(),
        Ok(None) => error_response(Error::NotFound("active managed task recovery not found".into())),
        Err(e) => error_response(Error::Other(e.to_string())),
    }
}

pub async fn confirm_recovery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, task, recovery_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo);
    if !valid_controller_credential(&headers) {
        return (StatusCode::FORBIDDEN, "controller credential required").into_response();
    }
    if let Err(response) = authorize_write(&state, &headers, repo_id).await {
        return response;
    }
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return error_response(Error::Other(e.to_string())),
    };
    let row = sqlx::query_as::<_, RecoveryWork>(
        "SELECT id, repo_id, task_id, run_id, operation_key, expected_revision, attempt_generation, idempotency_key, requester, reason, status
           FROM managed_task_recovery WHERE id = $1 AND repo_id = $2 AND task_id = $3 FOR UPDATE",
    ).bind(recovery_id).bind(repo).bind(task).fetch_optional(&mut *tx).await;
    let Some(recovery) = (match row {
        Ok(row) => row,
        Err(e) => return error_response(Error::Other(e.to_string())),
    }) else {
        return error_response(Error::NotFound("managed task recovery not found".into()));
    };
    if recovery.status == "confirmed" {
        let _ = tx.commit().await;
        return (StatusCode::OK, Json(recovery)).into_response();
    }
    let run_status: Option<String> =
        match sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1 FOR UPDATE")
            .bind(recovery.run_id)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(value) => value,
            Err(e) => return error_response(Error::Other(e.to_string())),
        };
    if !run_status
        .as_deref()
        .is_some_and(|status| matches!(status, "completed" | "failed" | "cancelled"))
    {
        return error_response(Error::Conflict(
            "controller must first confirm operation absence and cancel the old run".into(),
        ));
    }
    if let Err(e) = sqlx::query("UPDATE managed_job_intent SET state = 'blocked', dedup_key = dedup_key || ':recovered:' || id, operation_key = operation_key || ':recovered:' || id, updated_at = now() WHERE task_id = $1 AND dedup_key NOT LIKE '%:recovered:%'").bind(recovery.task_id).execute(&mut *tx).await {
        return error_response(Error::Other(e.to_string()));
    }
    let task_update = sqlx::query(
        "UPDATE agent_task task SET status = CASE WHEN NOT EXISTS (
               SELECT 1 FROM agent_task_dependency d JOIN agent_task blocker ON blocker.id = d.blocking_task_id
                WHERE d.blocked_task_id = task.id AND blocker.status <> 'done') THEN 'open' ELSE 'blocked' END,
             blocked_reason = CASE WHEN NOT EXISTS (
               SELECT 1 FROM agent_task_dependency d JOIN agent_task blocker ON blocker.id = d.blocking_task_id
                WHERE d.blocked_task_id = task.id AND blocker.status <> 'done') THEN NULL ELSE 'dependencies' END,
             claimed_by = NULL, claimed_at = NULL, completed_at = NULL, attempt_generation = attempt_generation + 1, updated_at = now()
          WHERE task.id = $1 AND task.repo_id = $2 AND task.status = 'in_progress' AND task.attempt_generation = $3",
    ).bind(recovery.task_id).bind(repo).bind(recovery.attempt_generation).execute(&mut *tx).await;
    match task_update {
        Ok(result) if result.rows_affected() == 1 => (),
        Ok(_) => {
            return error_response(Error::Conflict(
                "task revision or generation changed while recovery was stopping".into(),
            ));
        }
        Err(e) => return error_response(Error::Other(e.to_string())),
    }
    if let Err(e) = sqlx::query("SELECT agent_task_event_add($1, 'recovery_confirmed', $2, $3, $4)")
        .bind(recovery.task_id).bind(recovery.run_id).bind(&recovery.requester)
        .bind(serde_json::json!({"recovery_id": recovery.id, "attempt_generation": recovery.attempt_generation, "new_attempt_generation": recovery.attempt_generation + 1}))
        .execute(&mut *tx).await { return error_response(Error::Other(e.to_string())); }
    if let Err(e) = sqlx::query(
        "UPDATE managed_task_recovery SET status = 'confirmed', updated_at = now() WHERE id = $1",
    )
    .bind(recovery.id)
    .execute(&mut *tx)
    .await
    {
        return error_response(Error::Other(e.to_string()));
    }
    if let Err(e) = tx.commit().await {
        return error_response(Error::Other(e.to_string()));
    }
    if let Ok(updated_task) = state.agent_tasks.get(recovery.task_id).await {
        crate::agent_tasks::publish_task_status_changed(&state, &updated_task, "in_progress").await;
    }
    Json(RecoveryWork {
        status: "confirmed".into(),
        ..recovery
    })
    .into_response()
}
