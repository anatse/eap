//! Durable intent, submission, and bounded-reconciliation journal for
//! externally-owned side effects (`agent-work-continuity` tasks 2.5/2.6,
//! REQ-AWC-005/006). Storage lives in `crates/metadata::external_operation`;
//! this module owns authorization, the REST surface, and the one place
//! `crates/metadata`'s own persisted rows and `agent_controller_core`'s
//! *pure* reconcile-decision logic meet -- a decision this binary crate
//! is free to make (unlike `crates/agentgw`, which cannot depend on this
//! crate at all), so the reconcile state machine itself is never
//! duplicated here.
//!
//! | route | requires |
//! |---|---|
//! | `POST /repos/{id}/external-operations` | `write` on the repo |
//! | `GET /repos/{id}/external-operations/{operation_id}` | `read` on the repo |
//! | `POST /repos/{id}/external-operations/{operation_id}/submitted` | `write` on the repo |
//! | `POST /repos/{id}/external-operations/{operation_id}/wait` | `write` on the repo |
//! | `POST /repos/{id}/external-operations/{operation_id}/reconcile-result` | `write` on the repo |
//! | `POST /repos/{id}/external-operations/{operation_id}/cancel` | `write` on the repo |
//! | `GET /external-operations/due` | any authenticated caller |
//!
//! **`GET /external-operations/due` is deliberately not repo-scoped.**
//! The controller manages Kubernetes Jobs across however many
//! repositories it is configured for and has no standing list of "every
//! repository that might have something waiting" the way this crate's
//! ACL model otherwise assumes -- the same shape `/cluster/nodes`
//! already uses for the identical reason (an operational, cross-repo
//! query, not repository content). Bare authentication, no `Action`
//! check, matching that precedent exactly.
//!
//! **task 2.6's own named trap, addressed here directly**: losing the
//! waiting Agent Run's own lease must never be read as "the external
//! job finished." `reconcile-result` never infers success from silence
//! or from the run's own state -- only from a real `ReconcileResult`
//! the caller obtained from the adapter itself, applied through
//! `agent_controller_core::ExternalOperation::reconcile`'s own pure
//! rules (provenance-checked, `Unknown` never silently promoted to
//! `Succeeded`).

use crate::authn;
use crate::events;
use crate::outbox;
use crate::state::AppState;
use agent_controller_core::{ReconcileDecision, ReconcilePolicy, ReconcileResult};
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Duration, Utc};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngExt;
use sha2::{Digest, Sha256};
use common::{Error, RepoId};
use metadata::{AgentRunStatus, AgentRunUsageReport, ExternalOperation, ExternalOperationStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 24 hours: a deliberately generous default for a caller that does not
/// know its own external system's real turnaround time yet. Always
/// overridable per call -- REQ-AWC-006 requires a deadline exist, not
/// that every caller picks the same one.
const DEFAULT_WAIT_DEADLINE_SECS: i64 = 24 * 60 * 60;

fn error_response(error: Error) -> axum::response::Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "external operation API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see `authn.rs`'s own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Serialize)]
pub struct ExternalOperationResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub task_id: Option<Uuid>,
    pub operation_id: String,
    pub dedup_key: String,
    pub scope: String,
    pub permission: String,
    pub params_digest: String,
    pub status: String,
    pub external_job_id: Option<String>,
    pub provenance: Option<String>,
    pub waiting_run_id: Option<Uuid>,
    pub waiting_checkpoint_id: Option<Uuid>,
    pub reconcile_attempts: i32,
    pub next_reconcile_at: Option<DateTime<Utc>>,
    pub reconcile_deadline_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_token: Option<String>,
}

impl From<ExternalOperation> for ExternalOperationResponse {
    fn from(op: ExternalOperation) -> Self {
        Self {
            id: op.id,
            repo_id: op.repo_id.as_uuid(),
            task_id: op.task_id,
            operation_id: op.operation_id,
            dedup_key: op.dedup_key,
            scope: op.scope,
            permission: op.permission,
            params_digest: op.params_digest,
            status: op.status.as_str().to_string(),
            external_job_id: op.external_job_id,
            provenance: op.provenance,
            waiting_run_id: op.waiting_run_id,
            waiting_checkpoint_id: op.waiting_checkpoint_id,
            reconcile_attempts: op.reconcile_attempts,
            next_reconcile_at: op.next_reconcile_at,
            reconcile_deadline_at: op.reconcile_deadline_at,
            cancelled_at: op.cancelled_at,
            created_at: op.created_at,
            updated_at: op.updated_at,
            callback_token: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct RecordIntentRequest {
    pub operation_id: String,
    pub dedup_key: String,
    pub scope: String,
    pub permission: String,
    pub params_digest: String,
    #[serde(default)]
    pub task_id: Option<Uuid>,
}

pub async fn record_intent(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<RecordIntentRequest>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    if req.operation_id.trim().is_empty() || req.dedup_key.trim().is_empty() {
        return error_response(Error::InvalidInput("operation_id and dedup_key must not be empty".to_string()));
    }
    let token = {
        let mut bytes = [0u8; 32];
        rand::rng().fill(&mut bytes);
        URL_SAFE_NO_PAD.encode(bytes)
    };
    let token_hash = URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()));
    let expires_at = Utc::now() + Duration::hours(24);
    match state
        .external_operations
        .record_intent(Uuid::new_v4(), repo_id, req.task_id, &req.operation_id, &req.dedup_key, &req.scope, &req.permission, &req.params_digest, Some(&token_hash), Some(expires_at))
        .await
    {
        Ok(op) => {
            let mut response = ExternalOperationResponse::from(op);
            response.callback_token = Some(token);
            (StatusCode::CREATED, Json(response)).into_response()
        },
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct CallbackRequest {
    pub token: String,
    pub external_job_id: String,
    pub provenance: String,
}

/// Consumes the operation-scoped callback bearer exactly once. The callback
/// only records that Jenkins reached the operation; the regular reconciler
/// remains responsible for reading Jenkins' authoritative status.
pub async fn callback(
    State(state): State<AppState>,
    Path((id, operation_id)): Path<(Uuid, String)>,
    Json(req): Json<CallbackRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let token_hash = URL_SAFE_NO_PAD.encode(Sha256::digest(req.token.as_bytes()));
    let _operation = match state.external_operations.consume_callback_token(repo_id, &operation_id, &token_hash, Utc::now()).await {
        Ok(operation) => operation,
        Err(e) => return error_response(e),
    };
    match state.external_operations.set_status(repo_id, &operation_id, ExternalOperationStatus::Submitted, Some(&req.external_job_id), Some(&req.provenance)).await {
        Ok(updated) => Json(ExternalOperationResponse::from(updated)).into_response(),
        Err(e) => {
            tracing::error!(error = %e, operation_id, "callback token was consumed but operation status could not be recorded");
            error_response(e)
        }
    }
}

pub async fn get_operation(State(state): State<AppState>, headers: HeaderMap, Path((id, operation_id)): Path<(Uuid, String)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match state.external_operations.get(repo_id, &operation_id).await {
        Ok(op) => Json(ExternalOperationResponse::from(op)).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct MarkSubmittedRequest {
    pub external_job_id: String,
    pub provenance: String,
}

/// D3's own ordering: intent durable first, this call records that the
/// side-effect request actually went out -- separate from `record_intent`
/// so a crash between the two still leaves the intent behind.
pub async fn mark_submitted(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, operation_id)): Path<(Uuid, String)>,
    Json(req): Json<MarkSubmittedRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    match state
        .external_operations
        .set_status(repo_id, &operation_id, ExternalOperationStatus::Submitted, Some(&req.external_job_id), Some(&req.provenance))
        .await
    {
        Ok(op) => Json(ExternalOperationResponse::from(op)).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct WaitRequest {
    pub run_id: Uuid,
    pub checkpoint_id: Uuid,
    #[serde(default)]
    pub deadline_seconds: Option<i64>,
}

/// Task 2.6's own core move: the run releases its environment and parks
/// on this operation's own resolution. Requires the run to still be
/// `running` (`AgentRunStatus::can_transition_to` is the single source
/// of truth for whether this is legal, not a hand-rolled check here),
/// and the checkpoint to actually belong to that run -- resuming from
/// someone else's checkpoint is not a "wait," it is data corruption.
pub async fn wait(State(state): State<AppState>, headers: HeaderMap, Path((id, operation_id)): Path<(Uuid, String)>, Json(req): Json<WaitRequest>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let run = match state.agent_runs.get(req.run_id).await {
        Ok(run) => run,
        Err(e) => return error_response(e),
    };
    if run.repo_id != repo_id {
        return error_response(Error::NotFound(format!("agent run {}", req.run_id)));
    }
    let checkpoint = match state.checkpoints.get(req.checkpoint_id).await {
        Ok(checkpoint) => checkpoint,
        Err(e) => return error_response(e),
    };
    if checkpoint.run_id != req.run_id {
        return error_response(Error::InvalidInput("checkpoint does not belong to the requested Agent Run".to_string()));
    }
    let operation = match state.external_operations.get(repo_id, &operation_id).await {
        Ok(operation) => operation,
        Err(e) => return error_response(e),
    };
    if operation.waiting_run_id.is_some() {
        return error_response(Error::Conflict("this external operation already has a run waiting on it".to_string()));
    }

    if let Err(e) = state
        .agent_runs
        .transition(req.run_id, &run.subject, AgentRunStatus::WaitingExternal, Some("waiting on an external operation's own outcome"), None, &AgentRunUsageReport::default())
        .await
    {
        return error_response(e);
    }

    let policy = ReconcilePolicy::default();
    let now = Utc::now();
    let deadline_seconds = req.deadline_seconds.unwrap_or(DEFAULT_WAIT_DEADLINE_SECS).max(1);
    match state
        .external_operations
        .mark_waiting(repo_id, &operation_id, req.run_id, req.checkpoint_id, now + chrono::Duration::seconds(policy.initial_backoff_secs), now + chrono::Duration::seconds(deadline_seconds))
        .await
    {
        Ok(op) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, run_id = %req.run_id, operation_id, "agent run parked waiting on an external operation");
            Json(ExternalOperationResponse::from(op)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// Cross-repository by design -- see this module's own doc for why.
pub async fn list_due(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match state.external_operations.due_for_reconciliation(Utc::now(), 500).await {
        Ok(ops) => Json(ops.into_iter().map(ExternalOperationResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ReconcileResultRequest {
    Confirmed { external_job_id: String, provenance: String },
    NotFound,
    Unavailable { reason: String },
    Unknown { reason: String },
}

#[derive(Debug, Serialize)]
pub struct ReconcileOutcomeResponse {
    pub decision: String,
    pub operation: ExternalOperationResponse,
}

/// Applies one real `ReconcileResult` (obtained by the caller from the
/// adapter itself, never fabricated here) through the pure state
/// machine, then acts on the resulting `ReconcileDecision`:
///
/// - `Complete`: publishes the same `AgentCheckpointRecovery` event
///   `request_recovery` already uses, so continuation dispatch is one
///   single, already-proven mechanism regardless of *why* the run was
///   waiting -- a crash (task 2.2) or a deliberate external wait (2.6).
/// - `RetryWithSameDedupKey`: schedules the next bounded attempt, unless
///   the deadline or attempt limit has now been reached -- in which case
///   the wait ends as a real, recorded failure, never silent infinite
///   waiting.
/// - `Block`: the same real-failure ending, immediately.
pub async fn reconcile_result(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, operation_id)): Path<(Uuid, String)>,
    Json(req): Json<ReconcileResultRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    let operation = match state.external_operations.get(repo_id, &operation_id).await {
        Ok(operation) => operation,
        Err(e) => return error_response(e),
    };
    let Some(waiting_run_id) = operation.waiting_run_id else {
        return error_response(Error::Conflict("no Agent Run is currently waiting on this external operation".to_string()));
    };
    let waiting_checkpoint_id = operation.waiting_checkpoint_id.expect("waiting_run_id and waiting_checkpoint_id are always set together by `wait`");

    let mut core_op = agent_controller_core::ExternalOperation::intent(&operation.operation_id, &operation.dedup_key, &operation.scope, &operation.permission, &operation.params_digest);
    core_op.status = match operation.status {
        ExternalOperationStatus::IntentRecorded => agent_controller_core::ExternalOperationStatus::IntentRecorded,
        ExternalOperationStatus::Submitted => agent_controller_core::ExternalOperationStatus::Submitted,
        ExternalOperationStatus::Unknown => agent_controller_core::ExternalOperationStatus::Unknown,
        ExternalOperationStatus::Succeeded => agent_controller_core::ExternalOperationStatus::Succeeded,
        ExternalOperationStatus::Failed => agent_controller_core::ExternalOperationStatus::Failed,
        ExternalOperationStatus::Blocked => agent_controller_core::ExternalOperationStatus::Blocked,
    };
    let result = match req {
        ReconcileResultRequest::Confirmed { external_job_id, provenance } => ReconcileResult::Confirmed { external_job_id, provenance },
        ReconcileResultRequest::NotFound => ReconcileResult::NotFound,
        ReconcileResultRequest::Unavailable { reason } => ReconcileResult::Unavailable(reason),
        ReconcileResultRequest::Unknown { reason } => ReconcileResult::Unknown(reason),
    };
    let decision = core_op.reconcile(result);

    match &decision {
        ReconcileDecision::Complete => {
            let new_status = match core_op.status {
                agent_controller_core::ExternalOperationStatus::Succeeded => ExternalOperationStatus::Succeeded,
                _ => ExternalOperationStatus::Failed,
            };
            let updated = match state
                .external_operations
                .set_status(repo_id, &operation_id, new_status, core_op.external_job_id.as_deref(), core_op.provenance.as_deref())
                .await
            {
                Ok(updated) => updated,
                Err(e) => return error_response(e),
            };
            if let Err(e) = state.external_operations.record_reconcile_attempt(repo_id, &operation_id, None).await {
                return error_response(e);
            }
            if new_status == ExternalOperationStatus::Succeeded {
                publish_checkpoint_recovery(&state, repo_id, waiting_run_id, waiting_checkpoint_id).await;
            } else {
                fail_waiting_run(&state, waiting_run_id, "external operation result provenance did not match the recorded operation").await;
            }
            (StatusCode::OK, Json(ReconcileOutcomeResponse { decision: "complete".to_string(), operation: ExternalOperationResponse::from(updated) })).into_response()
        }
        ReconcileDecision::RetryWithSameDedupKey => {
            let policy = ReconcilePolicy::default();
            let now = Utc::now();
            let attempts_after = operation.reconcile_attempts as u32 + 1;
            let deadline_hit = operation.reconcile_deadline_at.is_some_and(|deadline| now >= deadline);
            let attempts_hit = attempts_after >= policy.max_attempts;
            if deadline_hit || attempts_hit {
                let reason = if deadline_hit { "external operation reconciliation deadline was reached with no completing event or confirmation" } else { "external operation reconciliation exhausted its bounded retry limit" };
                let updated = match state.external_operations.set_status(repo_id, &operation_id, ExternalOperationStatus::Unknown, None, None).await {
                    Ok(updated) => updated,
                    Err(e) => return error_response(e),
                };
                let updated = match state.external_operations.record_reconcile_attempt(repo_id, &operation_id, None).await {
                    Ok(_) => updated,
                    Err(e) => return error_response(e),
                };
                fail_waiting_run(&state, waiting_run_id, reason).await;
                (StatusCode::OK, Json(ReconcileOutcomeResponse { decision: "timed_out".to_string(), operation: ExternalOperationResponse::from(updated) })).into_response()
            } else {
                let next = now + backoff(&policy, operation.reconcile_attempts as u32);
                let updated = match state.external_operations.set_status(repo_id, &operation_id, ExternalOperationStatus::Unknown, None, None).await {
                    Ok(_) => match state.external_operations.record_reconcile_attempt(repo_id, &operation_id, Some(next)).await {
                        Ok(updated) => updated,
                        Err(e) => return error_response(e),
                    },
                    Err(e) => return error_response(e),
                };
                (StatusCode::OK, Json(ReconcileOutcomeResponse { decision: "retry".to_string(), operation: ExternalOperationResponse::from(updated) })).into_response()
            }
        }
        ReconcileDecision::Block(reason) => {
            let updated = match state.external_operations.set_status(repo_id, &operation_id, ExternalOperationStatus::Blocked, None, None).await {
                Ok(updated) => updated,
                Err(e) => return error_response(e),
            };
            if let Err(e) = state.external_operations.record_reconcile_attempt(repo_id, &operation_id, None).await {
                return error_response(e);
            }
            fail_waiting_run(&state, waiting_run_id, reason).await;
            (StatusCode::OK, Json(ReconcileOutcomeResponse { decision: "block".to_string(), operation: ExternalOperationResponse::from(updated) })).into_response()
        }
    }
}

fn backoff(policy: &ReconcilePolicy, attempts: u32) -> chrono::Duration {
    agent_controller_core::backoff_after_attempt(policy, attempts)
}

/// Reuses `agent_checkpoints::request_recovery`'s own event exactly --
/// one proven continuation-dispatch mechanism, used whether the run is
/// waking from a crash (task 2.2) or a deliberate external wait (2.6).
async fn publish_checkpoint_recovery(state: &AppState, repo_id: RepoId, run_id: Uuid, checkpoint_id: Uuid) {
    let event = events::AgentCheckpointRecovery { repo_id: repo_id.to_string(), run_id: run_id.to_string(), checkpoint_id: checkpoint_id.to_string() };
    let payload = match serde_json::to_value(event) {
        Ok(payload) => payload,
        Err(error) => {
            tracing::error!(%error, %run_id, "failed to serialize a resolved-wait checkpoint recovery event");
            return;
        }
    };
    if let Err(error) = outbox::record_event(&state.db_pool, repo_id.as_uuid(), events::AGENT_CHECKPOINT_RECOVERY_TOPIC, &format!("{run_id}:{checkpoint_id}"), &payload).await {
        tracing::error!(%error, %run_id, "resolved external operation but failed to record its checkpoint recovery outbox event");
    }
}

/// The one waiting run's own story ends here when reconciliation gives
/// up -- REQ-AWC-006's second scenario ("нет завершающего события" ->
/// "timeout/неопределённость зафиксирован"), never left `waiting_external`
/// forever.
async fn fail_waiting_run(state: &AppState, run_id: Uuid, reason: &str) {
    let Ok(run) = state.agent_runs.get(run_id).await else {
        tracing::error!(%run_id, "resolved-wait failure path could not read the waiting Agent Run");
        return;
    };
    if let Err(error) = state.agent_runs.transition(run_id, &run.subject, AgentRunStatus::Failed, Some(reason), Some("external_operation_unresolved"), &AgentRunUsageReport::default()).await {
        tracing::error!(%error, %run_id, "failed to transition a waiting Agent Run to failed after an unresolved external operation");
    }
}

#[derive(Debug, Serialize)]
pub struct CancelResponse {
    pub operation: ExternalOperationResponse,
}

/// D3's own rule, enforced structurally: this only ever stops *future*
/// reconciliation attempts (`cancel`'s own implementation clears
/// `next_reconcile_at`, never touches `status`) -- a completed external
/// side effect stays completed even once nobody is watching for it
/// anymore.
pub async fn cancel(State(state): State<AppState>, headers: HeaderMap, Path((id, operation_id)): Path<(Uuid, String)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    match state.external_operations.cancel(repo_id, &operation_id).await {
        Ok(op) => Json(CancelResponse { operation: ExternalOperationResponse::from(op) }).into_response(),
        Err(e) => error_response(e),
    }
}
