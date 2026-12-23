//! REST surface for Pilot Track PT-1's durable Agent Run.
//!
//! The route is repository-scoped so every read and state change reuses the
//! platform's normal repository authorization boundary. The run owner is the
//! authenticated subject; an agent cannot transition another subject's run
//! merely by guessing its UUID.

use crate::authn;
use crate::state::AppState;
use agent_controller_core::review_redaction::REVIEW_INPUT_REDACTED_EVENT;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use common::{Error, Oid, RepoId};
use metadata::{AgentRun, AgentRunFeedbackEvent, AgentRunStatus, CatalogKind, NewAgentRun, RiskFacts};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

#[derive(Debug, Serialize)]
pub struct AgentRunResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) review_fix: Option<crate::ai_review_fix::ReviewFixCheckout>,
    pub id: Uuid,
    pub repo_id: Uuid,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub execution_plan_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub profile_version: Option<i32>,
    pub agent_identity_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_catalog_entity_id: Option<Uuid>,
    /// REQ-ECI-004: the deployment version the run was created with, so a
    /// retry/recovery can prove it continues the same configuration instead of
    /// re-resolving a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_version: Option<i32>,
    pub gateway_mode: String,
    pub status: &'static str,
    pub context_pack_id: Option<Uuid>,
    /// Hash of the immutable Context Pack manifest attached to this run.
    /// Repeated on run reads so the UI and auditors can pin the exact
    /// context without fetching the full manifest first.
    pub context_pack_manifest_hash: Option<String>,
    pub grant_id: Option<Uuid>,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reported_cost_micros: Option<i64>,
    pub usage_source: Option<String>,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    /// REQ-ARJ-001: whether a detailed journal was written for this run (fixed when the run was created).
    pub journal_enabled: bool,
    /// REQ-ARJ-006: the journal has a gap from this entry (the worker could not record it); `journal_incomplete` says so.
    pub journal_incomplete: bool,
    pub journal_first_missing_seq: Option<i32>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// The immutable deterministic policy result created with this run.
    pub policy_decision_id: Option<Uuid>,
    pub risk_class: Option<String>,
    /// Returned only from create; credentials are never repeated by reads.
    pub grant_token: Option<String>,
    /// Sanitized managed-start diagnostics, populated on single-run reads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<agentgw::task_history::DiagnosticProjection>,
    /// `agent-work-continuity` task 2.7 (REQ-AWC-009): the concrete
    /// external operation this run is parked on, when `status` is
    /// `waiting_external` -- a real, linked object, not a bare "blocked"
    /// badge that leaves the actual cause and its own direction
    /// (something this run is waiting *on*, not something waiting on
    /// this run) for the reader to guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_external_operation: Option<WaitingExternalOperationResponse>,
}

#[derive(Debug, Serialize)]
pub struct WaitingExternalOperationResponse {
    pub operation_id: String,
    pub scope: String,
    pub permission: String,
    pub status: String,
    pub reconcile_attempts: i32,
    pub next_reconcile_at: Option<chrono::DateTime<chrono::Utc>>,
    pub reconcile_deadline_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl From<metadata::ExternalOperation> for WaitingExternalOperationResponse {
    fn from(op: metadata::ExternalOperation) -> Self {
        Self {
            operation_id: op.operation_id,
            scope: op.scope,
            permission: op.permission,
            status: op.status.as_str().to_string(),
            reconcile_attempts: op.reconcile_attempts,
            next_reconcile_at: op.next_reconcile_at,
            reconcile_deadline_at: op.reconcile_deadline_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AgentRunFeedbackEventResponse {
    pub id: Uuid,
    pub agent_run_id: Uuid,
    pub event_key: String,
    pub topic: String,
    pub merge_request_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub sha: Option<String>,
    pub context: Option<String>,
    pub conclusion: Option<String>,
    pub payload: serde_json::Value,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<AgentRunFeedbackEvent> for AgentRunFeedbackEventResponse {
    fn from(event: AgentRunFeedbackEvent) -> Self {
        Self {
            id: event.id,
            agent_run_id: event.agent_run_id,
            event_key: event.event_key,
            topic: event.topic,
            merge_request_id: event.merge_request_id,
            repo_id: event.repo_id,
            sha: event.sha,
            context: event.context,
            conclusion: event.conclusion,
            payload: event.payload,
            created_at: event.created_at,
        }
    }
}

impl From<AgentRun> for AgentRunResponse {
    fn from(run: AgentRun) -> Self {
        Self {
            id: run.id,
            repo_id: run.repo_id.as_uuid(),
            system_id: run.system_id,
            spec_change_id: run.spec_change_id,
            agent_task_id: run.agent_task_id,
            repository_change_id: run.repository_change_id,
            parent_run_id: run.parent_run_id,
            execution_plan_id: run.execution_plan_id,
            subject: run.subject,
            token_kind: run.token_kind,
            harness: run.harness,
            provider: run.provider,
            model_id: run.model_id,
            profile_id: run.profile_id,
            profile_version: run.profile_version,
            agent_identity_id: None,
            deployment_catalog_entity_id: run.deployment_catalog_entity_id,
            deployment_version: run.deployment_version,
            gateway_mode: run.gateway_mode,
            status: run.status.as_str(),
            context_pack_id: run.context_pack_id,
            context_pack_manifest_hash: None,
            grant_id: run.grant_id,
            started_at: run.started_at,
            finished_at: run.finished_at,
            input_tokens: run.input_tokens,
            output_tokens: run.output_tokens,
            reported_cost_micros: run.reported_cost_micros,
            usage_source: run.usage_source,
            outcome: run.outcome,
            summary: run.summary,
            journal_enabled: run.journal_enabled,
            journal_incomplete: run.journal_first_missing_seq.is_some(),
            journal_first_missing_seq: run.journal_first_missing_seq,
            created_at: run.created_at,
            updated_at: run.updated_at,
            policy_decision_id: None,
            risk_class: None,
            grant_token: None,
            review_fix: None,
            diagnostics: None,
            waiting_external_operation: None,
        }
    }
}

async fn agent_run_response(state: &AppState, run: AgentRun) -> Result<AgentRunResponse, Error> {
    let policy: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, risk_class FROM agent_run_policy_decision WHERE agent_run_id = $1",
    )
    .bind(run.id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read Agent Run policy decision: {error}")))?;
    let context_pack_manifest_hash: Option<String> = sqlx::query_scalar(
        "SELECT manifest_hash FROM context_pack WHERE run_id = $1",
    )
    .bind(run.id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read Agent Run Context Pack hash: {error}")))?;
    let agent_identity_id: Option<Uuid> = sqlx::query_scalar("SELECT agent_identity_id FROM agent_run WHERE id = $1")
        .bind(run.id)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read Agent Run identity: {error}")))?
        .flatten();
    // Only a `waiting_external` run can plausibly be parked on an
    // operation -- other statuses skip the lookup entirely rather than
    // running a query whose answer can only ever be "no" for them.
    let waiting_external_operation = if run.status == AgentRunStatus::WaitingExternal {
        state.external_operations.find_by_waiting_run(run.id).await?
    } else {
        None
    };
    let review_fix = crate::ai_review_fix::checkout_for_run(&state.db_pool, run.id).await?;
    let mut response = AgentRunResponse::from(run);
    response.review_fix = review_fix;
    if let Some((id, risk_class)) = policy {
        response.policy_decision_id = Some(id);
        response.risk_class = Some(risk_class);
    }
    response.context_pack_manifest_hash = context_pack_manifest_hash;
    response.agent_identity_id = agent_identity_id;
    response.waiting_external_operation = waiting_external_operation.map(WaitingExternalOperationResponse::from);
    Ok(response)
}

async fn context_pack_response(state: &AppState, pack: metadata::ContextPack) -> agentgw::ContextPackOutput {
    let source_ref = pack
        .manifest
        .pointer("/repository/source_ref")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let resolved_ref = if source_ref.is_empty() {
        state.git_backend.resolve_head(pack.repo_id).await.ok().flatten()
    } else {
        Some(source_ref.to_string())
    };
    let current_source_sha = if let Some(resolved_ref) = resolved_ref {
        match state.git_backend.list_refs(pack.repo_id).await {
            Ok(refs) => {
                let candidates = [
                    format!("refs/heads/{resolved_ref}"),
                    format!("refs/tags/{resolved_ref}"),
                    resolved_ref.clone(),
                ];
                refs.iter()
                    .find(|reference| candidates.iter().any(|candidate| candidate == &reference.name))
                    .map(|reference| reference.target.to_string())
                    .or_else(|| Oid::new(resolved_ref).ok().map(|oid| oid.to_string()))
            }
            Err(_) => None,
        }
    } else {
        None
    };
    let is_stale = current_source_sha.as_ref().map(|current| current != &pack.source_sha);
    let mut response = agentgw::ContextPackOutput::from(pack);
    response.current_source_sha = current_source_sha;
    response.is_stale = is_stale;
    response
}

#[derive(Debug, Deserialize)]
pub struct CreateAgentRunRequest {
    /// A preallocated identity is accepted only for a durable managed retry reservation.
    #[serde(default)]
    pub id: Option<Uuid>,
    pub harness: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub system_id: Option<Uuid>,
    #[serde(default)]
    pub spec_change_id: Option<Uuid>,
    #[serde(default)]
    pub agent_task_id: Option<Uuid>,
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    #[serde(default)]
    pub parent_run_id: Option<Uuid>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub profile_version: Option<i32>,
    /// Present only for a managed run. These fields pin the deployment and
    /// SecretStore reference selected by the controller before it creates a Job.
    #[serde(default)]
    pub deployment_id: Option<String>,
    #[serde(default)]
    pub deployment_version: Option<i32>,
    #[serde(default)]
    pub model_secret_store: Option<String>,
    #[serde(default)]
    pub model_secret_name: Option<String>,
    #[serde(default)]
    pub model_secret_version: Option<i32>,
    /// A run of the context A/B sample names the merged merge request that solved its task (context-ab-eval REQ-CAB-002).
    #[serde(default)]
    pub reference_merge_request_id: Option<Uuid>,
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
async fn model_credential_binding(
    state: &AppState,
    repo_id: RepoId,
    request: &CreateAgentRunRequest,
) -> Result<Option<(String, Uuid, i32, String, String, Option<i32>)>, Error> {
    let values = [
        request.deployment_id.is_some(),
        request.deployment_version.is_some(),
        request.model_secret_store.is_some(),
        request.model_secret_name.is_some(),
    ];
    if values.iter().all(|present| !present) {
        return Ok(None);
    }
    if values.iter().any(|present| !present)
        || request.profile_id.is_none()
        || request.profile_version.is_none()
    {
        return Err(Error::InvalidInput("managed model credential binding requires profile, deployment, and secret reference fields".into()));
    }
    let deployment_id = request.deployment_id.as_deref().unwrap_or_default();
    let deployment_version = request.deployment_version.unwrap_or_default();
    let profile_id = request.profile_id.as_deref().unwrap_or_default();
    let profile_version = request.profile_version.unwrap_or_default();
    let store = request.model_secret_store.as_deref().unwrap_or_default();
    let name = request.model_secret_name.as_deref().unwrap_or_default();
    if deployment_id.trim().is_empty() || deployment_version <= 0 || store.trim().is_empty() || name.trim().is_empty() {
        return Err(Error::InvalidInput("managed model credential binding contains an empty or invalid reference".into()));
    }
    let org: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1")
        .bind(repo_id.as_uuid())
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to resolve the managed run repository organization: {e}")))?;
    let Some((Some(org_id),)) = org else {
        return Err(Error::InvalidInput("managed model credentials require an organization-owned repository".into()));
    };
    let deployments = state.model_catalog.list(Some(org_id), Some(CatalogKind::Deployment)).await?;
    let requested_entity_id = Uuid::parse_str(deployment_id).ok();
    let deployment = deployments.iter().find(|entity| {
        requested_entity_id.map_or(entity.slug == deployment_id, |id| entity.id == id)
    }).ok_or_else(|| Error::NotFound(format!("model deployment {deployment_id}")))?;
    if deployment.version != deployment_version || deployment.body["enabled"] != true {
        return Err(Error::Conflict("the selected model deployment changed or is disabled; redispatch the task".into()));
    }
    let profiles = state.model_catalog.list(Some(org_id), Some(CatalogKind::Profile)).await?;
    let profile = profiles.iter().find(|entity| entity.slug == profile_id)
        .ok_or_else(|| Error::NotFound(format!("agent profile {profile_id}")))?;
    if profile.version != profile_version || profile.body["ready"] != true {
        return Err(Error::Conflict("the selected agent profile changed or is not ready; redispatch the task".into()));
    }
    let runtimes = state.model_catalog.list(Some(org_id), Some(CatalogKind::Runtime)).await?;
    if !runtimes.iter().any(|runtime| {
        runtime.body["enabled"] == true
            && runtime.body["profile_id"] == profile_id
            // The runtime names its profile by slug and follows the profile as it is edited (the catalog feed
            // does the same); the version it was written with is not compared. The profile's own current
            // version was checked against the requested one above.
            && runtime.body["deployment"] == deployment.slug
    }) {
        return Err(Error::Forbidden("the selected deployment is not an enabled runtime of this profile".into()));
    }
    let provider_id = deployment.body["provider"].as_str().unwrap_or_default();
    let providers = state.model_catalog.list(Some(org_id), Some(CatalogKind::Provider)).await?;
    let provider = providers.iter().find(|entity| entity.slug == provider_id)
        .ok_or_else(|| Error::NotFound(format!("model provider {provider_id}")))?;
    if provider.body["enabled"] != true {
        return Err(Error::Conflict("the selected model provider is disabled; redispatch the task".into()));
    }
    let reference = &provider.body["secret_ref"];
    if reference["store"].as_str() != Some(store)
        || reference["name"].as_str() != Some(name)
        || reference["version"].as_i64() != request.model_secret_version.map(i64::from)
    {
        return Err(Error::Conflict("the provider credential reference changed; redispatch the task".into()));
    }
    if store == "platform" {
        let version = request.model_secret_version.ok_or_else(|| Error::InvalidInput("platform credentials require an explicit secret version".into()))?;
        let exists: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3")
            .bind(org_id)
            .bind(name)
            .bind(version)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to validate the selected SecretStore reference: {e}")))?;
        if exists.is_none() {
            return Err(Error::Conflict("the selected SecretStore credential was rotated or revoked; redispatch the task".into()));
        }
    }
    Ok(Some((deployment.slug.clone(), deployment.id, deployment_version, store.to_owned(), name.to_owned(), request.model_secret_version)))
}

#[derive(Debug, Deserialize)]
pub struct ListAgentRunsQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct TransitionAgentRunRequest {
    pub status: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
    /// `agent-run-usage-reporting` (REQ-AOBS-003): see
    /// `agentgw::TransitionAgentRunParams`'s own doc for the identical
    /// MCP-side fields this mirrors -- REST and MCP report usage the same
    /// way, `COALESCE`d onto the run, never overwritten by an omission.
    #[serde(default)]
    pub input_tokens: Option<i64>,
    #[serde(default)]
    pub output_tokens: Option<i64>,
    #[serde(default)]
    pub reported_cost_micros: Option<i64>,
    #[serde(default)]
    pub usage_source: Option<String>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct AgentRunPolicyEvaluationResponse {
    pub id: Uuid,
    pub agent_run_id: Uuid,
    pub action: String,
    pub verdict: String,
    pub policy_version: String,
    pub risk_class: String,
    pub facts: serde_json::Value,
    pub decision: serde_json::Value,
    pub reason: String,
    pub requested_paths: Vec<String>,
    pub facts_hash: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Present when a human already approved this exact evaluation. The
    /// evaluation's own `verdict` stays `human_gate`/`escalate` (it is an
    /// immutable fact); approval is a separate row. The UI must use this to
    /// stop showing an approved evaluation as pending.
    pub approval_id: Option<Uuid>,
    pub approved_by: Option<String>,
    pub approved_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// One `agent_run_policy_evaluation` row awaiting a human decision, with
/// enough of its parent Agent Run's own context (`repo-scoped-agent-path-
/// policy` task 1.4, REQ-AEP-003) for a repo-wide "what needs my attention"
/// list to be useful without a second round-trip per row -- the same reason
/// `AgentRunPolicyEvaluationResponse` alone (scoped to one already-known
/// run) isn't enough here.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct PendingAgentRunPolicyEvaluationResponse {
    pub id: Uuid,
    pub agent_run_id: Uuid,
    pub action: String,
    pub verdict: String,
    pub policy_version: String,
    pub risk_class: String,
    pub facts: serde_json::Value,
    pub decision: serde_json::Value,
    pub reason: String,
    pub requested_paths: Vec<String>,
    pub facts_hash: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub run_harness: String,
    pub run_subject: String,
    pub run_started_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct ApproveAgentRunPolicyRequest {
    pub policy_evaluation_id: Uuid,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AgentRunPolicyApprovalResponse {
    pub approval_id: Uuid,
    pub repo_id: Uuid,
    pub run_id: Uuid,
    pub policy_evaluation_id: Uuid,
    pub action: String,
    pub risk_class: String,
    pub approved_by: String,
    pub approver_kind: String,
    pub reason: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// REQ-MAR-021: what the platform did with the approved continuation.
    pub continuation: ApprovalContinuationResponse,
}

#[derive(Debug, Serialize, Clone)]
pub struct ApprovalContinuationResponse {
    /// `requested`, `already_requested`, `not_applicable` or `blocked`.
    pub status: String,
    pub reason: Option<String>,
    pub checkpoint_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
struct AgentRunPolicyApprovalError {
    code: &'static str,
    message: String,
    run_id: Uuid,
    run_status: &'static str,
    policy_evaluation_id: Uuid,
    next_action: &'static str,
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "agent run API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
pub(crate) async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
    action: Action,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[allow(clippy::result_large_err)]
pub(crate) async fn authorize_run_lifecycle(
    state: &AppState, headers: &HeaderMap, repo_id: RepoId, run_id: Uuid, action: Action,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate_for_run(state, headers, Some(run_id)).await?;
    state.authorizer.enforce(&claims, Resource::Repository(repo_id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub(crate) async fn get_owned(state: &AppState, repo_id: RepoId, run_id: Uuid) -> Result<AgentRun, Error> {
    let run = state.agent_runs.get(run_id).await?;
    if run.repo_id != repo_id {
        return Err(Error::NotFound(format!(
            "agent run {run_id} on repo {repo_id}"
        )));
    }
    Ok(run)
}

/// Records the server-confirmed revocation of a run-scoped grant. This is a
/// separate provenance action rather than an inferred PAT-list state: an
/// auditor can follow Agent Run -> grant -> revoke event after the token is
/// no longer usable.
async fn record_grant_revocation(state: &AppState, repo_id: RepoId, subject: &str, token_kind: &str, run_id: Uuid, grant_id: Uuid) {
    record_grant_revocation_in(&state.db_pool, repo_id, subject, token_kind, run_id, grant_id).await
}

/// The same attribution for a caller that has a pool and no request (`agent_run_liveness_sweep`): a terminal transition and
/// a background sweep must leave the same `revoke_agent_run_grant` record, so an operator sees one kind of revocation, not
/// two.
pub(crate) async fn record_grant_revocation_in(pool: &PgPool, repo_id: RepoId, subject: &str, token_kind: &str, run_id: Uuid, grant_id: Uuid) {
    if let Err(error) = sqlx::query(
        "INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, agent_run_id)
         VALUES ($1, $2, $3, 'revoke_agent_run_grant', $4, $5)",
    )
    .bind(repo_id.as_uuid())
    .bind(subject)
    .bind(token_kind)
    .bind(grant_id.to_string())
    .bind(run_id)
    .execute(pool)
    .await
    {
        tracing::warn!(%error, %run_id, %grant_id, "Agent Run grant was revoked but its provenance row could not be recorded");
    }
}

/// Returns the actual PAT kind for REST callers when the credential is a PAT.
/// JWT and SSH-backed callers are human by default here; they do not carry the
/// PAT kind marker, while MCP uses its transport-side `verify_with_kind` path.
pub(crate) async fn token_kind(state: &AppState, headers: &HeaderMap) -> &'static str {
    let presented = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            if let Some(token) = value.strip_prefix("Bearer ") {
                Some(token.to_string())
            } else if let Some(encoded) = value.strip_prefix("Basic ") {
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()?;
                let credentials = String::from_utf8(decoded).ok()?;
                Some(credentials.split_once(':')?.1.to_string())
            } else {
                None
            }
        });
    match presented {
        Some(secret) => match auth::pat::verify_with_kind(&state.db_pool, &secret).await {
            Ok(auth::pat::VerifiedPat { kind: auth::pat::TokenKind::Agent, .. }) => "agent",
            _ => "human",
        },
        None => "human",
    }
}

/// REQ-SDEL-005: the post-creation half of the hold fence. The admission
/// check and the run INSERT are two statements, so a hold installed in
/// between is caught here: the just-created run is failed (no grant has been
/// minted yet) and the same human-readable refusal REST has always given is
/// returned.
pub(crate) async fn reject_if_held_after_creation(
    state: &AppState,
    run: &AgentRun,
    subject: &str,
) -> Result<(), Error> {
    let Some(task_id) = run.agent_task_id else {
        return Ok(());
    };
    if let Err(error) = metadata::agent_task::ensure_execution_released(&state.db_pool, task_id).await {
        let reason = match error {
            Error::Conflict(message) => message,
            other => other.to_string(),
        };
        let _ = state.agent_runs.transition(
            run.id, subject, AgentRunStatus::Failed, Some("execution release installed between admission and creation"),
            Some("execution_hold_race"), &metadata::AgentRunUsageReport::default(),
        ).await;
        return Err(Error::Conflict(reason));
    }
    Ok(())
}

async fn validate_links(
    state: &AppState,
    repo_id: RepoId,
    request: &CreateAgentRunRequest,
    subject: &str,
) -> Result<(), Error> {
    if let Some(task_id) = request.agent_task_id {
        let task = state.agent_tasks.get(task_id).await?;
        if task.repo_id != repo_id {
            return Err(Error::InvalidInput(
                "agent_task_id belongs to another repository".to_string(),
            ));
        }
        if task.execution_release == "held" {
            return Err(Error::Conflict(
                "Agent Runs cannot start while the task is held for execution release".to_string(),
            ));
        }
        // REQ-SDEL-005: one shared check for task and change holds, so the MCP
        // run-creation path refuses them exactly like this one does.
        metadata::agent_task::ensure_execution_released(&state.db_pool, task_id)
            .await
            .map_err(|error| match error {
                Error::Conflict(message) => Error::Conflict(message),
                other => Error::Other(other.to_string()),
            })?;
        let execution_status: Option<String> = sqlx::query_scalar(
            "SELECT execution.status
               FROM agent_task task
               JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
              WHERE task.id = $1 AND task.repo_id = $2",
        )
        .bind(task_id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        if execution_status.is_some_and(|status| status != "active") {
            return Err(Error::Conflict(
                "Agent Runs cannot start while their product-process execution is not active".to_string(),
            ));
        }
    }
    if let Some(repository_change_id) = request.repository_change_id {
        let linked_repo: Option<Uuid> =
            sqlx::query_scalar("SELECT repo_id FROM repository_change WHERE id = $1")
                .bind(repository_change_id)
                .fetch_optional(&state.db_pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        if linked_repo != Some(repo_id.as_uuid()) {
            return Err(Error::InvalidInput(
                "repository_change_id does not belong to this repository".to_string(),
            ));
        }
    }
    if let Some(parent_run_id) = request.parent_run_id {
        let parent = get_owned(state, repo_id, parent_run_id).await?;
        if parent.subject != subject {
            return Err(Error::InvalidInput(
                "parent_run_id belongs to another subject".to_string(),
            ));
        }
    }
    Ok(())
}

pub async fn create_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<CreateAgentRunRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if request.harness.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "harness must not be empty").into_response();
    }
    if request.profile_id.is_some() != request.profile_version.is_some() {
        return (StatusCode::BAD_REQUEST, "profile_id and profile_version must be provided together").into_response();
    }
    let profile_allowed_tools = if let (Some(profile_id), Some(profile_version)) = (&request.profile_id, request.profile_version) {
        if profile_id.trim().is_empty() || profile_version <= 0 {
            return (StatusCode::BAD_REQUEST, "profile_id must not be empty and profile_version must be positive").into_response();
        }
        match agentgw::profile_allowed_tools_for_run(&state.db_pool, repo_id, profile_id, profile_version).await {
            Ok(Some(tools)) => Some(tools),
            Ok(None) => return (StatusCode::BAD_REQUEST, "profile does not exist at the requested version in the repository organization").into_response(),
            Err(error) => return error_response(Error::Other(format!("failed to load Agent Run profile grant: {error}"))),
        }
    } else {
        None
    };
    let agent_identity_id = match agentgw::verified_managed_identity_for_run(
        &state.db_pool, &headers, repo_id, request.profile_id.as_deref(), request.profile_version,
    ).await {
        Ok(identity) => identity,
        Err(agentgw::ManagedIdentityError::Unauthorized) => {
            return (StatusCode::FORBIDDEN, "registered agent identity requires a valid controller credential").into_response();
        }
        Err(agentgw::ManagedIdentityError::Internal(error)) => return error_response(Error::Other(error)),
    };
    if let Err(error) = validate_links(&state, repo_id, &request, &claims.subject).await {
        return error_response(error);
    }
    let credential_binding = match model_credential_binding(&state, repo_id, &request).await {
        Ok(binding) => binding,
        Err(error) => return error_response(error),
    };
    if let Some((_, deployment_id, _, _, _, _)) = credential_binding.as_ref() {
        match crate::model_catalog::managed_deployment_budget_available(&state, *deployment_id).await {
            Ok(Some(budget)) if budget.incompatible.is_some() => {
                let (max_output, limit) = budget.incompatible.unwrap_or_default();
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "code":"token_budget_incompatible",
                        "message":format!("deployment configuration cannot admit any request: max_output_tokens ({max_output}) is larger than token_limit ({limit}); edit the deployment, waiting does not help"),
                        "retry_at":null,
                        "max_output_tokens":max_output,
                        "token_limit":limit,
                    })),
                )
                    .into_response();
            }
            Ok(Some(budget)) if !budget.available => {
                let retry_at = budget.retry_at.unwrap_or_else(|| chrono::Utc::now() + chrono::Duration::minutes(1));
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({
                        "code":"token_budget",
                        "message":"deployment token budget cannot admit a managed run",
                        "retry_at":retry_at
                    })),
                )
                    .into_response();
            }
            Ok(Some(_) | None) => {}
            Err(error) => return error_response(error),
        }
    }
    let kind = token_kind(&state, &headers).await;
    let subject = claims.subject.clone();
    let task_tags = match request.agent_task_id {
        Some(task_id) => match state.agent_tasks.get(task_id).await {
            Ok(task) => task.skill_tags,
            Err(error) => return error_response(error),
        },
        None => Vec::new(),
    };
    let process_tools = match request.agent_task_id {
        Some(task_id) => match agentgw::pinned_process_tools_for_task(&state.db_pool, task_id).await {
            Ok(tools) => tools,
            Err(error) => return error_response(Error::Other(format!("failed to read the chain's process for the run scope: {error}"))),
        },
        None => None,
    };
    let pslc_pins: Option<(Option<String>, Option<String>)> = if let Some(task_id) = request.agent_task_id {
        match sqlx::query_as(
            "SELECT instance.limits->>'profile_pin', instance.limits->>'deployment_pin'
               FROM pslc_workflow_attempt attempt JOIN pslc_workflow_instance instance ON instance.id = attempt.instance_id
              WHERE attempt.id = $1 AND attempt.execution_project_id = $2",
        ).bind(task_id).bind(id).fetch_optional(&state.db_pool).await {
            Ok(pins) => pins,
            Err(error) => return error_response(Error::Other(error.to_string())),
        }
    } else {
        None
    };
    if let Some((profile, deployment)) = &pslc_pins {
        let selected_profile = request.profile_id.as_ref().zip(request.profile_version)
            .map(|(id, version)| format!("{id}@{version}"));
        let selected_deployment = request.deployment_id.as_ref().zip(request.deployment_version)
            .map(|(id, version)| format!("{id}@{version}"));
        if agent_identity_id.is_none() || request.harness != "managed" || claims.agent_scope.agent_run_id.is_some()
            || profile.is_none() || deployment.is_none() || profile != &selected_profile || deployment != &selected_deployment
        {
            return error_response(Error::Forbidden("PSLC requires its pinned deployment and a verified managed controller".into()));
        }
    }
    let mut grant_scope = agentgw::run_scope_for_chain(
        repo_id,
        &claims.agent_scope,
        &task_tags,
        profile_allowed_tools.as_deref(),
        process_tools.as_deref(),
    );
    if pslc_pins.is_some() {
        if let Some(tools) = &mut grant_scope.tool_allowlist {
            tools.retain(|tool| agentgw::EXPLORE_WORKER_OWN_TOOLS.contains(&tool.as_str())
                || matches!(tool.as_str(), "get_repo_tree" | "get_file_content" | "search_code" | "find_code_references"));
            if !tools.is_empty() {
                tools.push("pslc-prepare".into());
            }
        }
        grant_scope.mcp_connections = Some(Vec::new());
    }
    let fix_task = request.agent_task_id.filter(|_| task_tags.iter().any(|tag| tag == "ai-review-fix"));
    if fix_task.is_some()
        && (request.harness != "managed"
            || !grant_scope.tool_allowlist.as_ref().is_some_and(|tools| tools.iter().any(|tool| tool == "apply_review_fix")))
    {
        return error_response(Error::Forbidden("the fix task requires a managed profile authorized for apply_review_fix".into()));
    }
    if grant_scope.repo_ids.as_ref().is_some_and(Vec::is_empty)
        || grant_scope.tool_allowlist.as_ref().is_some_and(Vec::is_empty)
    {
        return (StatusCode::FORBIDDEN, "the profile, task, and caller scopes have no permitted tools or repository in common").into_response();
    }
    // Compute the same platform-owned risk inputs used by MCP before creating
    // either the run or its child grant. REST and MCP must not mint materially
    // different execution scopes for the same profile/task.
    let repository_count = if let Some(system_id) = request.system_id {
        match sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM system_repository WHERE system_id = $1",
        )
        .bind(system_id)
        .fetch_one(&state.db_pool)
        .await
        {
            Ok(count) => count.max(1) as u32,
            Err(error) => return error_response(Error::Other(format!("failed to inspect Agent Run repository scope: {error}"))),
        }
    } else {
        1
    };
    let default_branch = match state.git_backend.resolve_head(repo_id).await {
        Ok(branch) => branch,
        Err(error) => return error_response(Error::Other(format!("failed to inspect target branch for risk policy: {error}"))),
    };
    let effective_rules = match state.branch_protection.list_effective_rules(repo_id).await {
        Ok(rules) => rules,
        Err(error) => return error_response(Error::Other(format!("failed to inspect branch policy for risk evaluation: {error}"))),
    };
    let target_ref = default_branch.as_deref().map(|branch| format!("refs/heads/{branch}"));
    let matched_rule = target_ref.as_deref().and_then(|ref_name| metadata::matching_rule(&effective_rules, ref_name));
    let risk_facts = RiskFacts {
        repository_count,
        // The concrete write ref is known only when an operation is evaluated.
        protected_branch: false,
        required_check_count: matched_rule.map(|rule| rule.required_check_contexts.len() as u32).unwrap_or(0),
        required_check_contexts: matched_rule.map(|rule| rule.required_check_contexts.clone()).unwrap_or_default(),
        ..RiskFacts::default()
    };
    let mut risk_decision = metadata::evaluate_risk(&risk_facts);
    if risk_decision.risk_class != metadata::RiskClass::High {
        risk_decision.allowed_path_globs = match state.agent_run_path_policy.resolve_for(
            repo_id,
            &state.agent_run_path_policy_config.allowed_path_globs,
        ).await {
            Ok(resolved) => resolved.allowed_path_globs,
            Err(error) => {
                tracing::warn!(%error, %repo_id, "failed to resolve repository Agent Run path policy, falling back to the deployment default");
                state.agent_run_path_policy_config.allowed_path_globs.clone()
            }
        };
    }
    let replayed_run = if let Some(run_id) = request.id {
        let reserved: bool = match sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM managed_job_retry
              WHERE child_run_id = $1 AND repo_id = $2 AND task_id = $3
                AND parent_run_id = $4 AND state IN ('reserved', 'run_created'))",
        )
        .bind(run_id)
        .bind(repo_id.as_uuid())
        .bind(request.agent_task_id)
        .bind(request.parent_run_id)
        .fetch_one(&state.db_pool)
        .await {
            Ok(reserved) => reserved,
            Err(error) => return error_response(Error::Other(format!("failed to validate managed retry identity: {error}"))),
        };
        if !reserved || request.harness != "managed" {
            return error_response(Error::InvalidInput("preallocated run id is not an active managed retry reservation".into()));
        }
        let exists: bool = match sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_run WHERE id = $1 AND repo_id = $2)")
            .bind(run_id).bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await {
            Ok(exists) => exists,
            Err(error) => return error_response(Error::Other(error.to_string())),
        };
        if exists {
            match state.agent_runs.get(run_id).await {
                Ok(existing) if existing.agent_task_id == request.agent_task_id
                    && existing.parent_run_id == request.parent_run_id
                    && existing.subject == subject
                    && existing.status == AgentRunStatus::Created => Some(existing),
                Ok(_) => return error_response(Error::Conflict("preallocated Agent Run identity is already used by a different run".into())),
                Err(error) => return error_response(error),
            }
        } else {
            None
        }
    } else {
        None
    };
    let replayed = replayed_run.is_some();
    if let Some(reference) = request.reference_merge_request_id
        && !replayed
        && let Err(reason) = agentgw::context_reference::check_reference_merge_request(&state.db_pool, repo_id.as_uuid(), reference).await
    {
        return error_response(Error::InvalidInput(reason));
    }
    let run = if let Some(existing) = replayed_run {
        existing
    } else {
        let run = NewAgentRun {
        id: request.id.unwrap_or_else(Uuid::new_v4),
        repo_id,
        system_id: request.system_id,
        spec_change_id: request.spec_change_id,
        agent_task_id: request.agent_task_id,
        repository_change_id: request.repository_change_id,
        parent_run_id: request.parent_run_id,
        subject: subject.clone(),
        token_kind: kind.to_string(),
        harness: request.harness.clone(),
        provider: request.provider,
        model_id: request.model_id,
        profile_id: request.profile_id,
        profile_version: request.profile_version,
        deployment_id: credential_binding.as_ref().map(|binding| binding.0.clone()),
        deployment_catalog_entity_id: credential_binding.as_ref().map(|binding| binding.1),
        deployment_version: credential_binding.as_ref().map(|binding| binding.2),
        model_secret_store: credential_binding.as_ref().map(|binding| binding.3.clone()),
        model_secret_name: credential_binding.as_ref().map(|binding| binding.4.clone()),
        model_secret_version: credential_binding.and_then(|binding| binding.5),
    };
        let created = if let Some(attempt_id) = run.agent_task_id.filter(|_| pslc_pins.is_some()) {
            metadata::PostgresAgentRunRepository::new(state.db_pool.clone()).create_for_pslc_attempt(attempt_id, run).await
        } else {
            state.agent_runs.create(run).await
        };
        match created {
            Ok(run) => run,
            Err(error) => return error_response(error),
        }
    };
    if let Some(reference) = request.reference_merge_request_id
        && !replayed
        && let Err(reason) = agentgw::context_reference::pin_reference_merge_request(&state.db_pool, run.id, reference).await
    {
        return error_response(Error::Other(reason));
    }
    // REQ-SDEL-005: validate_links checked the hold before admission, but the
    // check and the run INSERT are two statements -- a hold installed in
    // between must not leave a live run behind. The re-check after creation
    // (skipped for a replayed identity) closes that window: the just-created
    // run is failed before any grant is minted.
    if !replayed
        && let Err(reason) = reject_if_held_after_creation(&state, &run, &subject).await
    {
        return error_response(reason);
    }
    if let Some(identity_id) = agent_identity_id
        && let Err(error) = sqlx::query("UPDATE agent_run SET agent_identity_id = $1 WHERE id = $2")
            .bind(identity_id).bind(run.id).execute(&state.db_pool).await
    {
        return error_response(Error::Other(format!("failed to persist managed agent identity: {error}")));
    }
    if let Some(task_id) = fix_task
        && let Err(error) = crate::ai_review_fix::bind_attempt(&state, repo_id, task_id, run.id).await
    {
        let _ = state.agent_runs.transition(
            run.id, &subject, AgentRunStatus::Failed, Some("review fix admission refused"),
            Some("review_fix_not_admitted"), &metadata::AgentRunUsageReport::default(),
        ).await;
        return error_response(error);
    }
    let grant = match auth::pat::create_agent_scoped_for_run(
        &state.db_pool,
        &subject,
        &format!("agent-run-{}", request.harness),
        // REQ-AEP-010: a run may declare a deadline of hours; a token that expires inside it cannot write the
        // journal or the terminal report. The lifetime is operator configuration (APP_AGENT_RUN_GRANT_TTL_SECONDS),
        // so it covers the deployment's accepted deadlines without becoming an unbounded credential -- the run's
        // end revokes it.
        Some(chrono::Utc::now() + chrono::Duration::seconds(state.agent_run_grant_ttl_seconds)),
        grant_scope,
        run.id,
    )
    .await
    {
        Ok(grant) => grant,
        Err(error) => {
            let _ = state.agent_runs.transition(
                run.id,
                &subject,
                AgentRunStatus::Failed,
                Some("failed to mint the run-scoped grant"),
                Some("grant_creation_failed"),
                &metadata::AgentRunUsageReport::default(),
            ).await;
            return error_response(error);
        }
    };
    // REST-created managed runs use the same persisted risk boundary as MCP
    // runs.  The worker's run-scoped grant is checked by MCP before every
    // write; without this row the first write fails with "no persisted risk
    // policy decision", leaving a real managed coding run unable to publish
    // its already-created commit.
    let policy_decision_id = Uuid::new_v4();
    let facts_json = match serde_json::to_value(&risk_facts) {
        Ok(value) => value,
        Err(error) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &subject).await;
            return error_response(Error::Other(format!("failed to serialize Agent Run risk facts: {error}")));
        }
    };
    let mut decision_json = match serde_json::to_value(&risk_decision) {
        Ok(value) => value,
        Err(error) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &subject).await;
            return error_response(Error::Other(format!("failed to serialize Agent Run risk decision: {error}")));
        }
    };
    // S4 REQ-AAU-001: pin the run's starting mode; later changes cannot
    // silently expand it.
    if let Ok(policy) = metadata::agent_autonomy_policy::resolve_for(
        &state.db_pool, repo_id, &task_tags, metadata::AutonomyMode::StrictControl, false,
    ).await
        && let Some(decision) = decision_json.as_object_mut()
    {
        decision.insert("autonomy_mode".into(), serde_json::json!(policy.mode.as_str()));
    }
    if !replayed
        && let Err(error) = sqlx::query(
        "INSERT INTO agent_run_policy_decision (id, agent_run_id, policy_version, risk_class, facts, decision) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(policy_decision_id)
    .bind(run.id)
    .bind(&risk_decision.policy_version)
    .bind(risk_decision.risk_class.as_str())
    .bind(facts_json)
    .bind(decision_json)
    .execute(&state.db_pool)
    .await
    {
        let _ = auth::pat::revoke(&state.db_pool, grant.id, &subject).await;
        return error_response(Error::Other(format!("failed to persist Agent Run risk policy decision: {error}")));
    }
    let run = match state
        .agent_runs
        .set_grant_id(run.id, &subject, grant.id)
        .await
    {
        Ok(run) => run,
        Err(error) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &subject).await;
            return error_response(error);
        }
    };
    let mut response = match agent_run_response(&state, run).await {
        Ok(response) => response,
        Err(error) => return error_response(error),
    };
    response.grant_token = Some(grant.token);
    (StatusCode::CREATED, Json(response)).into_response()
}

pub async fn list_agent_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<ListAgentRunsQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    match state.agent_runs.list_for_repo(repo_id, limit).await {
        Ok(runs) => {
            let mut responses = Vec::with_capacity(runs.len());
            for run in runs {
                match agent_run_response(&state, run).await {
                    Ok(response) => responses.push(response),
                    Err(error) => return error_response(error),
                }
            }
            Json(responses).into_response()
        }
        Err(error) => error_response(error),
    }
}

pub async fn get_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize_run_lifecycle(&state, &headers, repo_id, run_id, Action::Read).await {
        return response;
    }
    match get_owned(&state, repo_id, run_id).await {
        Ok(run) => {
            let diagnostics = match agentgw::task_history::read_run_diagnostics(
                state.agent_tasks.as_ref(), run.agent_task_id, run.id, run.harness == "managed",
            ).await {
                Ok(diagnostics) => diagnostics,
                Err(error) => return error_response(error),
            };
            match agent_run_response(&state, run).await {
            Ok(mut response) => {
                response.diagnostics = Some(diagnostics);
                Json(response).into_response()
            }
            Err(error) => error_response(error),
            }
        }
        Err(error) => error_response(error),
    }
}

pub async fn get_agent_run_context_pack(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    match state.context_packs.get_for_run(run_id).await {
        Ok(pack) => Json(context_pack_response(&state, pack).await).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
pub struct CompiledContextQuery {
    budget_tokens: Option<u64>,
    hits_per_kind: Option<i64>,
}

/// context-fabric 3.1: the compiled pack of a task, the same answer the `compile_context_pack` MCP tool gives.
/// The gateway is built from the state's own fields as the `/mcp` route builds it, because the compilation lives on it.
pub async fn get_compiled_context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, task_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<CompiledContextQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let gateway = agentgw::AgentGateway::new(
        state.db_pool.clone(),
        state.authorizer.clone(),
        state.metadata.clone(),
        state.spec.clone(),
        std::sync::Arc::new(agentgw::ImpactAnalysis::new(state.authorizer.clone(), state.metadata.clone(), state.architecture.clone(), state.git_backend.clone())),
        state.git_backend.clone(),
        state.search_index.clone(),
        state.merge_requests.clone(),
        state.branch_protection.clone(),
        state.mr_reviews.clone(),
        state.commit_comments.clone(),
        state.code_intel.clone(),
        state.rationale_graph.clone(),
        state.embedder.clone(),
        state.vector_index.clone(),
        state.organizations.clone(),
        state.role_bindings.clone(),
        state.system_repositories.clone(),
        state.git_clone_base_url.clone(),
        state.kata_runtime_class.clone(),
        state.task_references.clone(),
        state.task_tracker.clone(),
        state.keycloak.clone(),
        state.validation_image_allowlist.clone(),
        state.check_runs.clone(),
        state.agent_tasks.clone(),
        state.agent_runs.clone(),
        state.context_packs.clone(),
        state.checkpoints.clone(),
        state.blob_store.clone(),
        std::sync::Arc::new(crate::agent_run_journal::ServerRunSecretMasker::new(state.clone())),
        std::sync::Arc::new(crate::mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
        state.mcp_gateway_enabled.clone(),
    )
    // REQ-UVE-011 (EE-1 task 3.2): the run-scoped gateway answers the gate
    // from the same server evaluator as REST and the mounted MCP route.
    .with_authoritative_merge_gate(std::sync::Arc::new(crate::merge_requests::ServerAuthoritativeMergeGate(state.clone())));
    match gateway.compile_context_for_task(&claims, repo_id, task_id, query.budget_tokens, query.hits_per_kind).await {
        Ok(compiled) => Json(compiled).into_response(),
        // -32600 invalid request and -32602 invalid params: the caller's input, not a fault of the platform.
        Err(error) if error.code.0 == -32600 || error.code.0 == -32602 => (StatusCode::BAD_REQUEST, error.message.to_string()).into_response(),
        Err(error) => {
            tracing::error!(error = %error.message, "compiled context request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

pub async fn get_agent_run_feedback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    match state.agent_run_feedback.list_for_run(run_id, 200).await {
        Ok(events) => Json(events.into_iter().map(AgentRunFeedbackEventResponse::from).collect::<Vec<_>>()).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn get_agent_run_policy_evaluations(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    let rows: Result<Vec<AgentRunPolicyEvaluationResponse>, sqlx::Error> = sqlx::query_as(
        "SELECT e.id, e.agent_run_id, e.action, e.verdict, e.policy_version, e.risk_class, e.facts, e.decision,
                e.reason, e.requested_paths, e.facts_hash, e.created_at,
                a.id AS approval_id, a.approved_by, a.created_at AS approved_at
         FROM agent_run_policy_evaluation e
         LEFT JOIN agent_run_policy_approval a
                ON a.agent_run_id = e.agent_run_id AND a.policy_evaluation_id = e.id
         WHERE e.agent_run_id = $1
         ORDER BY e.created_at ASC",
    )
    .bind(run_id)
    .fetch_all(&state.db_pool)
    .await;
    match rows {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => error_response(Error::Other(format!("failed to list policy evaluations: {error}"))),
    }
}

/// `repo-scoped-agent-path-policy` task 1.4 (REQ-AEP-003): every
/// `human_gate`/`escalate` evaluation across this repository's Agent Runs
/// that has no matching `agent_run_policy_approval` row yet -- the
/// aggregate "what's waiting on me" list `get_agent_run_policy_evaluations`
/// above can't answer, since it's scoped to one already-known `run_id`.
/// `allow`/`deny`-verdict rows are excluded: neither one is ever
/// approvable (`approve_agent_run_policy`'s own `verdict` check below), so
/// listing them here would just be noise in an approvals inbox.
pub async fn list_pending_agent_run_policy_evaluations(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let rows: Result<Vec<PendingAgentRunPolicyEvaluationResponse>, sqlx::Error> = sqlx::query_as(
        "SELECT e.id, e.agent_run_id, e.action, e.verdict, e.policy_version, e.risk_class, e.facts, e.decision,
                e.reason, e.requested_paths, e.facts_hash, e.created_at,
                r.harness AS run_harness, r.subject AS run_subject, r.started_at AS run_started_at
         FROM agent_run_policy_evaluation e
         JOIN agent_run r ON r.id = e.agent_run_id
         LEFT JOIN agent_run_policy_approval a ON a.agent_run_id = e.agent_run_id AND a.policy_evaluation_id = e.id
         WHERE r.repo_id = $1
           AND r.status NOT IN ('completed', 'failed', 'cancelled', 'timed_out')
           AND e.verdict IN ('human_gate', 'escalate')
           AND a.id IS NULL
         ORDER BY e.created_at ASC",
    )
    .bind(repo_id.as_uuid())
    .fetch_all(&state.db_pool)
    .await;
    match rows {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => error_response(Error::Other(format!("failed to list pending policy evaluations: {error}"))),
    }
}

/// REQ-MAR-021: after a human approval, continue through the existing
/// checkpoint recovery path when it is safe. The durable run event is the
/// idempotency gate: a repeated approval returns the first outcome instead of
/// requesting a second continuation.
async fn approval_continuation(
    state: &AppState,
    run: &AgentRun,
) -> Result<ApprovalContinuationResponse, Error> {
    let blocked = |reason: String| ApprovalContinuationResponse {
        status: "blocked".to_owned(),
        reason: Some(reason),
        checkpoint_id: None,
    };
    if run.status != AgentRunStatus::WaitingHuman {
        return Ok(blocked(format!(
            "Agent Run is {}; approval does not start a new attempt automatically",
            run.status.as_str()
        )));
    }
    let Some(deployment_id) = run.deployment_catalog_entity_id else {
        return Ok(blocked("the execution configuration has no recorded deployment".to_owned()));
    };
    let Some(run_version) = run.deployment_version else {
        return Ok(blocked("the execution configuration has no recorded deployment version".to_owned()));
    };
    let deployment = state
        .model_catalog
        .get(deployment_id)
        .await
        .map_err(|error| Error::Other(format!("failed to read the pinned deployment: {error}")))?;
    if deployment.version != run_version {
        return Ok(blocked(format!(
            "the pinned deployment version changed from {run_version} to {}",
            deployment.version
        )));
    }
    if deployment.body.get("enabled") != Some(&serde_json::Value::Bool(true)) {
        return Ok(blocked("the pinned deployment is disabled".to_owned()));
    }
    if let (Some(profile_id), Some(profile_version)) = (run.profile_id.as_deref(), run.profile_version) {
        let profile_id = Uuid::parse_str(profile_id)
            .map_err(|_| Error::Other("the pinned profile identity is not a catalog UUID".to_owned()))?;
        match state.model_catalog.get_version(profile_id, profile_version).await {
            Ok(profile) if profile.body.get("ready") == Some(&serde_json::Value::Bool(true)) => {}
            Ok(_) => return Ok(blocked(format!("the pinned profile version {profile_version} is not ready"))),
            Err(_) => return Ok(blocked(format!("the pinned profile version {profile_version} is unavailable"))),
        }
    } else {
        return Ok(blocked("the execution configuration has no recorded profile version".to_owned()));
    }
    if let Some(task_id) = run.agent_task_id {
        let task_status: Option<String> = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1")
            .bind(task_id)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|error| Error::Other(format!("failed to read the task state: {error}")))?;
        if !matches!(task_status.as_deref(), Some("open" | "in_progress")) {
            return Ok(blocked("the task is no longer available for continuation".to_owned()));
        }
    } else {
        return Ok(blocked("the run has no task to continue".to_owned()));
    }
    match crate::model_catalog::managed_deployment_budget_available(state, deployment_id).await {
        Ok(Some(budget)) if !budget.available => {
            return Ok(blocked("the deployment token budget does not allow continuation".to_owned()));
        }
        Ok(_) => {}
        Err(error) => return Ok(blocked(format!("the deployment budget could not be checked: {error}"))),
    }
    let checkpoint_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_checkpoint \
         WHERE run_id = $1 AND state = 'PUBLISHED' AND expires_at > now() \
           AND COALESCE(manifest->>'task_prompt', '') <> '' \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(run.id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read the continuation checkpoint: {error}")))?;
    let Some(checkpoint_id) = checkpoint_id else {
        return Ok(blocked("no published checkpoint with a task prompt is available".to_owned()));
    };
    let competing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_run WHERE parent_run_id = $1 \
         AND status IN ('created', 'running', 'waiting_human') LIMIT 1",
    )
    .bind(run.id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to check for a competing continuation: {error}")))?;
    if competing.is_some() {
        return Ok(ApprovalContinuationResponse {
            status: "already_requested".to_owned(),
            reason: None,
            checkpoint_id: Some(checkpoint_id),
        });
    }
    Ok(ApprovalContinuationResponse {
        status: "requested".to_owned(),
        reason: None,
        checkpoint_id: Some(checkpoint_id),
    })
}

/// Persist the continuation outcome and, when requested, the existing
/// checkpoint-recovery outbox event in the same transaction as the approval.
/// A crash therefore leaves either both or neither; a retry of the approval
/// finds the durable event and does not request a second recovery.
async fn persist_approval_continuation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    repo_id: RepoId,
    run_id: Uuid,
    approval_id: Uuid,
    continuation: &ApprovalContinuationResponse,
) -> Result<(), Error> {
    let data = serde_json::json!({
        "approval_id": approval_id,
        "status": continuation.status,
        "reason": continuation.reason,
        "checkpoint_id": continuation.checkpoint_id,
    });
    sqlx::query(
        "INSERT INTO agent_run_event (run_id, seq, event, data) \
         SELECT $1, COALESCE(MAX(seq), 0) + 1, 'approval_continuation', $2 FROM agent_run_event WHERE run_id = $1",
    )
    .bind(run_id)
    .bind(&data)
    .execute(&mut **tx)
    .await
    .map_err(|error| Error::Other(format!("failed to record approval continuation: {error}")))?;
    if continuation.status == "requested"
        && let Some(checkpoint_id) = continuation.checkpoint_id
    {
        let event = crate::events::AgentCheckpointRecovery {
            repo_id: repo_id.as_uuid().to_string(),
            run_id: run_id.to_string(),
            checkpoint_id: checkpoint_id.to_string(),
        };
        let payload = serde_json::to_value(event).map_err(|error| Error::Other(error.to_string()))?;
        crate::outbox::record_event(
            &mut **tx,
            repo_id.as_uuid(),
            crate::events::AGENT_CHECKPOINT_RECOVERY_TOPIC,
            &format!("{run_id}:{checkpoint_id}"),
            &payload,
        )
        .await
        .map_err(|error| Error::Other(format!("failed to request checkpoint recovery: {error}")))?;
    }
    Ok(())
}

async fn stored_approval_continuation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run_id: Uuid,
    approval_id: Uuid,
) -> Result<Option<ApprovalContinuationResponse>, Error> {
    let stored: Option<(serde_json::Value,)> = sqlx::query_as(
        "SELECT data FROM agent_run_event \
         WHERE run_id = $1 AND event = 'approval_continuation' AND data->>'approval_id' = $2 \
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(run_id)
    .bind(approval_id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| Error::Other(format!("failed to read approval continuation: {error}")))?;
    Ok(stored.map(|(data,)| ApprovalContinuationResponse {
        status: data.get("status").and_then(serde_json::Value::as_str).unwrap_or("blocked").to_owned(),
        reason: data.get("reason").and_then(serde_json::Value::as_str).map(str::to_owned),
        checkpoint_id: data.get("checkpoint_id").and_then(serde_json::Value::as_str).and_then(|id| Uuid::parse_str(id).ok()),
    }))
}

pub async fn approve_agent_run_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<ApproveAgentRunPolicyRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a human credential may approve an Agent Run policy gate").into_response();
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if run.status.is_terminal() {
        return (
            StatusCode::CONFLICT,
            Json(AgentRunPolicyApprovalError {
                code: "agent_run_terminal",
                message: format!("Agent Run {run_id} is already terminal ({})", run.status.as_str()),
                run_id,
                run_status: run.status.as_str(),
                policy_evaluation_id: request.policy_evaluation_id,
                next_action: "create a new Agent Run and retry the operation",
            }),
        ).into_response();
    }
    let evaluation: Option<(Uuid, String, String, String, String)> = match sqlx::query_as(
        "SELECT id, action, verdict, risk_class, facts_hash
         FROM agent_run_policy_evaluation
         WHERE id = $1 AND agent_run_id = $2",
    )
    .bind(request.policy_evaluation_id)
    .bind(run_id)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(evaluation) => evaluation,
        Err(error) => return error_response(Error::Other(format!("failed to load policy evaluation: {error}"))),
    };
    let Some((evaluation_id, action, verdict, risk_class, facts_hash)) = evaluation else {
        return (StatusCode::NOT_FOUND, "policy evaluation is not attached to this Agent Run").into_response();
    };
    if !matches!(verdict.as_str(), "human_gate" | "escalate") {
        return (StatusCode::BAD_REQUEST, "only a human_gate or escalate evaluation can be approved").into_response();
    }
    if facts_hash.is_empty() {
        return (StatusCode::CONFLICT, "policy evaluation predates approval hashing and cannot be approved safely").into_response();
    }
    let continuation = match approval_continuation(&state, &run).await {
        Ok(continuation) => continuation,
        Err(error) => return error_response(error),
    };
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let inserted = match sqlx::query(
        "INSERT INTO agent_run_policy_approval
             (agent_run_id, policy_evaluation_id, action, risk_class, facts_hash, approved_by, approver_kind, reason)
         VALUES ($1, $2, $3, $4, $5, $6, 'human', $7)
         ON CONFLICT (agent_run_id, policy_evaluation_id) DO NOTHING",
    )
    .bind(run_id)
    .bind(evaluation_id)
    .bind(&action)
    .bind(&risk_class)
    .bind(&facts_hash)
    .bind(&claims.subject)
    .bind(&request.reason)
    .execute(&mut *tx)
    .await
    {
        Ok(result) => result,
        Err(error) => return error_response(Error::Other(format!("failed to persist policy approval: {error}"))),
    };
    let approval: (Uuid, String, String, String, String, Option<String>, chrono::DateTime<chrono::Utc>) = if inserted.rows_affected() == 0 {
        // A concurrent or repeated approval: serialize on the existing row,
        // then return the continuation it already durably recorded.
        let approval = match sqlx::query_as::<_, (Uuid, String, String, String, String, Option<String>, chrono::DateTime<chrono::Utc>)>(
            "SELECT id, action, risk_class, approved_by, approver_kind, reason, created_at
             FROM agent_run_policy_approval
             WHERE agent_run_id = $1 AND policy_evaluation_id = $2 FOR UPDATE",
        )
        .bind(run_id)
        .bind(evaluation_id)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(approval) => approval,
            Err(error) => return error_response(Error::Other(format!("failed to read persisted policy approval: {error}"))),
        };
        match stored_approval_continuation(&mut tx, run_id, approval.0).await {
            Ok(Some(stored)) => {
                if let Err(error) = tx.commit().await {
                    return error_response(Error::Other(error.to_string()));
                }
                return Json(AgentRunPolicyApprovalResponse {
                    approval_id: approval.0,
                    repo_id: id,
                    run_id,
                    policy_evaluation_id: evaluation_id,
                    action: approval.1,
                    risk_class: approval.2,
                    approved_by: approval.3,
                    approver_kind: approval.4,
                    reason: approval.5,
                    created_at: approval.6,
                    continuation: stored,
                }).into_response();
            }
            Ok(None) => approval,
            Err(error) => return error_response(error),
        }
    } else {
        match sqlx::query_as::<_, (Uuid, String, String, String, String, Option<String>, chrono::DateTime<chrono::Utc>)>(
            "SELECT id, action, risk_class, approved_by, approver_kind, reason, created_at
             FROM agent_run_policy_approval
             WHERE agent_run_id = $1 AND policy_evaluation_id = $2",
        )
        .bind(run_id)
        .bind(evaluation_id)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(approval) => approval,
            Err(error) => return error_response(Error::Other(format!("failed to read persisted policy approval: {error}"))),
        }
    };
    if let Err(error) = persist_approval_continuation(&mut tx, repo_id, run_id, approval.0, &continuation).await {
        return error_response(error);
    }
    if let Err(error) = tx.commit().await {
        return error_response(Error::Other(error.to_string()));
    }
    Json(AgentRunPolicyApprovalResponse {
        approval_id: approval.0,
        repo_id: id,
        run_id,
        policy_evaluation_id: evaluation_id,
        action: approval.1,
        risk_class: approval.2,
        approved_by: approval.3,
        approver_kind: approval.4,
        reason: approval.5,
        created_at: approval.6,
        continuation,
    }).into_response()
}

#[derive(Debug, Deserialize)]
pub struct RecordDeploymentUsageRequest {
    pub request_key: String,
    pub origin: String,
    #[serde(default)] pub deployment_catalog_entity_id: Option<Uuid>,
    #[serde(default)] pub input_tokens: Option<i64>,
    #[serde(default)] pub output_tokens: Option<i64>,
    #[serde(default)] pub provider_usage: Option<serde_json::Value>,
    pub request_outcome: String,
}

#[derive(Debug, Deserialize)]
pub struct AdmitDeploymentModelRequest {
    pub request_key: String,
    pub origin: String,
    pub estimated_input_tokens: i64,
    #[serde(default)] pub deployment_catalog_entity_id: Option<Uuid>,
}

pub async fn admit_deployment_model_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<AdmitDeploymentModelRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) if run.subject == claims.subject => run,
        Ok(_) => {
            return error_response(Error::Forbidden(
                "agent run belongs to another subject".into(),
            ));
        }
        Err(error) => return error_response(error),
    };
    if !matches!(run.status, AgentRunStatus::Created | AgentRunStatus::Running)
        || claims.agent_scope.agent_run_id != Some(run_id)
    {
        return error_response(Error::Forbidden("model admission requires the active run's grant".into()));
    }
    let Some(deployment_id) = request.deployment_catalog_entity_id.or(run.deployment_catalog_entity_id) else {
        return error_response(Error::InvalidInput(
            "agent run has no managed model deployment".into(),
        ));
    };
    let deployment = match state.model_catalog.get(deployment_id).await {
        Ok(deployment) if deployment.kind == CatalogKind::Deployment => deployment,
        Ok(_) => {
            return error_response(Error::InvalidInput(
                "agent run deployment is not a model deployment".into(),
            ));
        }
        Err(error) => return error_response(error),
    };
    // REQ-ECI-003/004: the run continues the deployment version it was
    // created with. A newer catalog version must not silently change the
    // executor's model or quota, nor the advisor's. The Worker and the
    // gateway both admit here; an advisor call keeps the advisor pin.
    let (advisor_id, advisor_version): (Option<Uuid>, Option<i32>) = match sqlx::query_as(
        "SELECT advisor_deployment_catalog_entity_id, advisor_deployment_version FROM agent_run WHERE id = $1",
    )
    .bind(run_id)
    .fetch_one(&state.db_pool)
    .await
    {
        Ok(pin) => pin,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let pinned_version = match request.deployment_catalog_entity_id {
        None => run.deployment_version,
        Some(id) if Some(id) == run.deployment_catalog_entity_id => run.deployment_version,
        Some(id) if Some(id) == advisor_id => advisor_version,
        Some(_) => None,
    };
    if let Some(pinned) = pinned_version
        && deployment.version != pinned
    {
        return error_response(Error::Conflict(format!(
            "agent run is pinned to deployment {deployment_id} version {pinned}, but the catalog now has version {}; refusing to change the execution configuration",
            deployment.version
        )));
    }
    let outcome = match model_core::admit(
        state.model_ledger.as_ref(),
        &model_core::DeploymentSettings::from_body(&deployment.body),
        model_core::AdmissionRequest {
            deployment_id,
            repo_id,
            run_id,
            subject: claims.subject,
            request_key: request.request_key,
            origin: request.origin,
            estimated_input_tokens: request.estimated_input_tokens,
        },
    ).await {
        Ok(outcome) => outcome,
        Err(error) => return error_response(error),
    };
    // The status, the code and the body of every outcome are the core's: the Model Gateway answers from the same place.
    (StatusCode::from_u16(outcome.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(outcome.body())).into_response()
}

#[derive(Debug, Serialize)]
pub struct DeploymentUsageEventResponse {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: Uuid,
    pub agent_run_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub provider_usage: Option<serde_json::Value>,
    pub is_unknown: bool,
    pub request_outcome: String,
    pub server_recorded_at: chrono::DateTime<chrono::Utc>,
    pub created: bool,
}

pub async fn record_deployment_usage(
    State(state): State<AppState>, headers: HeaderMap,
    Path((repo_uuid, run_id)): Path<(Uuid, Uuid)>, Json(request): Json<RecordDeploymentUsageRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) if run.subject == claims.subject => run,
        Ok(_) => return error_response(Error::Forbidden("agent run belongs to another subject".into())),
        Err(error) => return error_response(error),
    };
    let Some(deployment_id) = request.deployment_catalog_entity_id.or(run.deployment_catalog_entity_id) else {
        return error_response(Error::InvalidInput("agent run has no managed model deployment".into()));
    };
    if !matches!(run.status, AgentRunStatus::Created | AgentRunStatus::Running)
        || claims.agent_scope.agent_run_id != Some(run_id)
    {
        return error_response(Error::Forbidden("usage receipt requires the active run's grant".into()));
    }
    let input = model_core::NewDeploymentTokenUsageEvent {
        deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id,
        subject: claims.subject, request_key: request.request_key, origin: request.origin,
        input_tokens: request.input_tokens, output_tokens: request.output_tokens,
        provider_usage: request.provider_usage,
        request_outcome: request.request_outcome,
    };
    match state.model_ledger.record_deployment_usage(input).await {
        Ok((event, created)) => (
            if created { StatusCode::CREATED } else { StatusCode::OK },
            Json(DeploymentUsageEventResponse {
                id: event.id, deployment_catalog_entity_id: event.deployment_catalog_entity_id,
                repo_id: event.repo_id.as_uuid(), agent_run_id: event.agent_run_id,
                request_key: event.request_key, origin: event.origin, input_tokens: event.input_tokens,
                output_tokens: event.output_tokens, is_unknown: event.is_unknown,
                provider_usage: event.provider_usage,
                request_outcome: event.request_outcome, server_recorded_at: event.server_recorded_at, created,
            }),
        ).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn transition_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<TransitionAgentRunRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let status = match AgentRunStatus::parse(&request.status) {
        Ok(status) => status,
        Err(_) => return (StatusCode::BAD_REQUEST, "status must be one of created/running/waiting_feedback/waiting_human/completed/failed/cancelled/timed_out").into_response(),
    };
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    let usage = metadata::AgentRunUsageReport {
        input_tokens: request.input_tokens,
        output_tokens: request.output_tokens,
        reported_cost_micros: request.reported_cost_micros,
        usage_source: request.usage_source.clone(),
    };
    match state
        .agent_runs
        .transition(
            run_id,
            &claims.subject,
            status,
            request.summary.as_deref(),
            request.outcome.as_deref(),
            &usage,
        )
        .await
    {
        Ok(run) => {
            if run.status.is_terminal()
                && let Err(error) = state.model_ledger.mark_unreported_model_requests_unknown(run.id).await
            {
                tracing::warn!(%error, run_id = %run.id, "terminal run retained unresolved model request reservations conservatively");
            }
            if run.status.is_terminal()
                && let Some(grant_id) = run.grant_id
            {
                match auth::pat::revoke(&state.db_pool, grant_id, &claims.subject).await {
                    Ok(()) => record_grant_revocation(&state, repo_id, &claims.subject, token_kind(&state, &headers).await, run.id, grant_id).await,
                    Err(error) => tracing::warn!(%error, %grant_id, "failed to revoke terminal Agent Run grant"),
                }
            }
            match agent_run_response(&state, run).await {
                Ok(response) => Json(response).into_response(),
                Err(error) => error_response(error),
            }
        }
        Err(error) => error_response(error),
    }
}

#[derive(Deserialize)]
pub struct AdvisorConsultationRequest {
    purpose: String,
}

#[derive(Debug, Serialize)]
struct AdvisorConsultationGrant {
    granted: bool,
    used: u32,
    limit: u32,
}

/// The number of consultations the run's profile allows per attempt (REQ-ACI-016). A profile that names
/// no advisor deployment allows none, whatever number it carries: the count cannot outlive the advisor.
fn advisor_limit_of(profile: &serde_json::Value) -> u32 {
    let names_advisor = profile["advisor_deployment"].as_str().is_some_and(|slug| !slug.trim().is_empty());
    if !names_advisor {
        return 0;
    }
    profile["advisor_consultations_per_attempt"].as_u64().map_or(1, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// Takes one consultation of `run_id` if fewer than `limit` were taken. One transaction under a lock on
/// the run row, so concurrent takes (a restarted Pod beside its predecessor) cannot both get the last one.
async fn take_advisor_consultation(pool: &sqlx::PgPool, run_id: Uuid, purpose: &str, limit: u32) -> Result<AdvisorConsultationGrant, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM agent_run WHERE id = $1 FOR UPDATE").bind(run_id).fetch_one(&mut *tx).await?;
    let used: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_advisor_consultation WHERE run_id = $1").bind(run_id).fetch_one(&mut *tx).await?;
    let used = u32::try_from(used).unwrap_or(u32::MAX);
    if used >= limit {
        return Ok(AdvisorConsultationGrant { granted: false, used, limit });
    }
    sqlx::query("INSERT INTO agent_run_advisor_consultation (run_id, ordinal, purpose) VALUES ($1, $2, $3)")
        .bind(run_id)
        .bind(i32::try_from(used + 1).unwrap_or(i32::MAX))
        .bind(purpose)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(AdvisorConsultationGrant { granted: true, used: used + 1, limit })
}

/// `POST /repos/{id}/agent-runs/{run_id}/advisor-consultations` -- the worker asks whether it may consult
/// the advisor now (REQ-ACI-016). Only the run's own grant may ask; the limit is read here, from the
/// run's profile, so the worker cannot raise it. A refusal is an answer (`granted: false`), not an error.
pub async fn take_advisor_consultation_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<AdvisorConsultationRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // REQ-ACI-035: `write_test` is a consultation stage too; a run that fails at the red test never reaches
    // `plan`, and an advisor arm with zero consultations measures nothing.
    if !matches!(request.purpose.as_str(), "plan" | "write_test" | "failure") {
        return (StatusCode::BAD_REQUEST, "purpose must be plan, write_test or failure").into_response();
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if run.subject != claims.subject {
        return error_response(Error::Forbidden("only the run itself consults its advisor".into()));
    }
    if !matches!(run.status, AgentRunStatus::Created | AgentRunStatus::Running) {
        return error_response(Error::Conflict("the run is over; it consults no advisor".into()));
    }
    let Some(profile_id) = run.profile_id.as_deref() else {
        return error_response(Error::Conflict("the run has no profile, so no advisor limit".into()));
    };
    let org: Result<Option<(Option<Uuid>,)>, _> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(repo_id.as_uuid()).fetch_optional(&state.db_pool).await;
    let org_id = match org {
        Ok(Some((Some(org_id),))) => org_id,
        Ok(_) => return error_response(Error::Conflict("the run's repository has no organization".into())),
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let profiles = match state.model_catalog.list(Some(org_id), Some(CatalogKind::Profile)).await {
        Ok(profiles) => profiles,
        Err(error) => return error_response(error),
    };
    let Some(profile) = profiles.iter().find(|profile| profile.slug == profile_id) else {
        return error_response(Error::Conflict("the run's profile is no longer in the catalog".into()));
    };
    match take_advisor_consultation(&state.db_pool, run_id, &request.purpose, advisor_limit_of(&profile.body)).await {
        Ok(grant) => Json(grant).into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}

/// The worker events a run may record (REQ-ACI-005, task 5.1): the milestones of an attempt, not its whole
/// stdout. A fixed list, so a worker cannot fill the platform with whatever it likes.
const STAGE_EVENTS: &[&str] = &[
    "started", "checkout_completed", "checkpoint_restored", "checkpoint_not_restored", "context_injected", "context_skipped",
    "context_unavailable", "stage_skipped", "skill_variant", "plan_accepted", "plan_invalid", "evidence_test_named", "evidence_red",
    "declared_check", "check_started", "command_waiting", "check_finished", "advisor_consulted", "advisor_refused", "tool_history_trimmed", "committed",
    "merge_request_opened", "no_op", "finished", REVIEW_INPUT_REDACTED_EVENT,
];

/// The most events one run keeps; the rest are refused (`recorded: false`), never silently dropped.
const MAX_RUN_EVENTS: i64 = 200;

#[derive(Deserialize)]
pub struct RunEventRequest {
    event: String,
    #[serde(default)]
    data: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct AgentRunEventResponse {
    pub seq: i32,
    pub event: String,
    pub data: serde_json::Value,
    pub recorded_at: chrono::DateTime<chrono::Utc>,
}

fn sensitive_command_name(name: &str) -> bool {
    let name = name.trim_start_matches('-').split('=').next().unwrap_or(name).to_ascii_lowercase();
    ["token", "password", "secret", "credential", "auth", "key"].iter().any(|part| name.contains(part))
}

fn mask_sensitive_command_args(command: &mut serde_json::Value) {
    let Some(args) = command.as_array_mut() else { return };
    for index in 0..args.len() {
        let Some(argument) = args.get(index).and_then(serde_json::Value::as_str).map(str::to_owned) else { continue };
        if let Some((name, value)) = argument.split_once('=') {
            if !value.is_empty() && sensitive_command_name(name)
                && let Some(slot) = args.get_mut(index) {
                *slot = serde_json::json!(format!("{name}=***"));
            }
        } else if sensitive_command_name(&argument) && args.get(index + 1).and_then(serde_json::Value::as_str).is_some()
            && let Some(slot) = args.get_mut(index + 1) {
            *slot = serde_json::json!("***");
        }
    }
}

fn progress_event_data(
    event: &str,
    data: &serde_json::Value,
    masker: &crate::agent_run_journal::Masker,
) -> Option<serde_json::Value> {
    if event == REVIEW_INPUT_REDACTED_EVENT {
        return review_redaction_fields(data);
    }
    let mut masked = data.clone();
    masker.mask_value(&mut masked);
    let mut command = masked.get("command").filter(|value| value.is_array()).cloned().unwrap_or_else(|| serde_json::json!([]));
    mask_sensitive_command_args(&mut command);
    match event {
        "check_started" => Some(serde_json::json!({ "command": command })),
        "command_waiting" => Some(serde_json::json!({
            "command": command,
            "waited_seconds": masked.get("waited_seconds").and_then(serde_json::Value::as_u64).unwrap_or(0),
            "last_progress": masked.get("last_progress").and_then(serde_json::Value::as_str).unwrap_or("unknown"),
            "quiet_seconds": masked.get("quiet_seconds").and_then(serde_json::Value::as_u64).unwrap_or(0),
        })),
        "check_finished" => Some(serde_json::json!({
            "command": command,
            "exit_code": masked.get("exit_code").and_then(serde_json::Value::as_i64).unwrap_or(-1),
        })),
        // REQ-MAR-021: the durable approval continuation projection. The UI
        // reads these states from the run events endpoint, not from the
        // approval POST response, so they survive a page refresh.
        "approval_continuation" => Some(serde_json::json!({
            "status": masked.get("status").and_then(serde_json::Value::as_str).unwrap_or("blocked"),
            "reason": masked.get("reason").and_then(serde_json::Value::as_str),
            "checkpoint_id": masked.get("checkpoint_id").and_then(serde_json::Value::as_str),
            "continuation_run_id": masked.get("continuation_run_id").and_then(serde_json::Value::as_str),
        })),
        _ => None,
    }
}

fn review_redaction_fields(data: &serde_json::Value) -> Option<serde_json::Value> {
    let round = data["round"].as_u64().filter(|round| *round > 0)?;
    let redacted_values = data["redacted_values"].as_u64()?;
    Some(serde_json::json!({ "round": round, "redacted_values": redacted_values }))
}

/// `GET /repos/{id}/agent-runs/{run_id}/events` -- bounded, sanitized progress
/// milestones for the run card. Command output is already clipped by the worker
/// relay; this endpoint never reads the Kubernetes log stream.
pub async fn list_run_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    let masker = match crate::agent_run_journal::masker_for_run(&state, &headers, &run, id).await {
        Ok(masker) => masker,
        Err(error) => return error_response(error),
    };
    match sqlx::query_as::<_, (i32, String, serde_json::Value, chrono::DateTime<chrono::Utc>)>(
        "SELECT seq, event, data, recorded_at FROM agent_run_event WHERE run_id = $1 ORDER BY seq DESC LIMIT 200",
    )
    .bind(run_id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => Json(rows.into_iter().rev().filter_map(|(seq, event, data, recorded_at)| {
            progress_event_data(&event, &data, &masker).map(|data| AgentRunEventResponse { seq, event, data, recorded_at })
        }).collect::<Vec<_>>()).into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}

/// `POST /repos/{id}/agent-runs/{run_id}/events` -- the worker records one milestone of its own attempt.
/// Only the run itself (its grant's subject), while it is live; the event must be on the fixed list and its
/// data a small object. Takes the next `seq` under a lock on the run row, so two writers cannot collide.
pub async fn record_run_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<RunEventRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize_run_lifecycle(&state, &headers, repo_id, run_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if !STAGE_EVENTS.contains(&request.event.as_str()) {
        return (StatusCode::BAD_REQUEST, "event is not one of the milestones a run may record").into_response();
    }
    let data = if request.data.is_null() { serde_json::json!({}) } else { request.data };
    if !data.is_object() || data.to_string().len() > 8192 {
        return (StatusCode::BAD_REQUEST, "data must be an object of at most 8 KiB").into_response();
    }
    let run = match get_owned(&state, repo_id, run_id).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if run.subject != claims.subject {
        return error_response(Error::Forbidden("only the run itself records its events".into()));
    }
    if !matches!(run.status, AgentRunStatus::Created | AgentRunStatus::Running) {
        return error_response(Error::Conflict("the run is over; it records no more events".into()));
    }
    let (data, review_id) = if request.event == REVIEW_INPUT_REDACTED_EVENT {
        if claims.agent_scope.agent_run_id != Some(run_id) || run.context_pack_id.is_none() {
            return error_response(Error::Forbidden("review redaction requires the active review run's grant and Context Pack".into()));
        }
        let Some(data) = review_redaction_fields(&data) else {
            return error_response(Error::InvalidInput("review redaction requires a positive round and a nonnegative count".into()));
        };
        let review_id: Option<Uuid> = match sqlx::query_scalar(
            "SELECT review_run.id FROM ai_review_process_task task
             JOIN ai_review_run review_run ON review_run.id = task.review_run_id
             JOIN context_pack pack ON pack.id = $3 AND pack.run_id = $4 AND pack.manifest = review_run.context_manifest
             WHERE task.agent_task_id = $1 AND review_run.repo_id = $2
               AND review_run.state IN ('queued', 'running') AND review_run.context_blocker IS NULL",
        ).bind(run.agent_task_id).bind(id).bind(run.context_pack_id).bind(run_id).fetch_optional(&state.db_pool).await {
            Ok(review_id) => review_id,
            Err(error) => return error_response(Error::Other(error.to_string())),
        };
        let Some(review_id) = review_id else {
            return error_response(Error::Forbidden("the run is not part of an active managed review".into()));
        };
        (data, Some(review_id))
    } else {
        let mut data = data;
        let masker = match crate::agent_run_journal::masker_for_run(&state, &headers, &run, id).await {
            Ok(masker) => masker,
            Err(error) => return error_response(error),
        };
        masker.mask_value(&mut data);
        (data, None)
    };
    let recorded: Result<bool, sqlx::Error> = async {
        let mut tx = state.db_pool.begin().await?;
        sqlx::query("SELECT id FROM agent_run WHERE id = $1 FOR UPDATE").bind(run_id).fetch_one(&mut *tx).await?;
        let held: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_event WHERE run_id = $1").bind(run_id).fetch_one(&mut *tx).await?;
        if held >= MAX_RUN_EVENTS {
            return Ok(false);
        }
        sqlx::query("INSERT INTO agent_run_event (run_id, seq, event, data) VALUES ($1, $2, $3, $4)")
            .bind(run_id)
            .bind(i32::try_from(held + 1).unwrap_or(i32::MAX))
            .bind(&request.event)
            .bind(&data)
            .execute(&mut *tx)
            .await?;
        if let Some(review_id) = review_id {
            sqlx::query("INSERT INTO audit_event (event_type, payload) VALUES ('managed-review-model-call', $1)")
                .bind(serde_json::json!({
                    "run_id": review_id, "agent_run_id": run_id, "repo_id": id,
                    "deployment_id": run.deployment_catalog_entity_id,
                    "round": data.get("round").and_then(serde_json::Value::as_u64).unwrap_or_default(),
                    "redacted_values": data.get("redacted_values").and_then(serde_json::Value::as_u64).unwrap_or_default(),
                }))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(true)
    }
    .await;
    match recorded {
        Ok(recorded) => Json(serde_json::json!({ "recorded": recorded })).into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}

/// `GET /orgs/{id}/agent-run-journal` -- the organization's detailed-journal setting (REQ-ARJ-001), readable by any member.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn get_journal_settings(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<metadata::AgentRunJournalSettings>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    state.authorizer.enforce(&claims, Resource::Organization(common::OrgId::new(org_id)), Action::Read).await.map_err(authn::forbidden)?;
    let settings = state.organizations.journal_settings(common::OrgId::new(org_id)).await.map_err(crate::model_catalog::error_response)?;
    Ok(Json(settings))
}

/// `PUT /orgs/{id}/agent-run-journal` -- switches the journal on or off and sets its retention (1..365 days); `Admin` on the
/// organization. Runs already under way keep the value they were created with.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn put_journal_settings(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Json(request): Json<metadata::AgentRunJournalSettings>) -> Result<Json<metadata::AgentRunJournalSettings>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = crate::model_catalog::require_admin(&state, claims, org_id, None).await?;
    let settings = state.organizations.set_journal_settings(common::OrgId::new(org_id), request).await.map_err(crate::model_catalog::error_response)?;
    crate::model_catalog::record(&state, org_id, None, "agent_run_journal_changed", &claims.subject).await;
    Ok(Json(settings))
}

/// `GET /orgs/{id}/dynamic-parameters` -- the registry of runtime parameters with each one's name,
/// description, type, bounds, current and default value. Any member with `Read` sees it.
#[allow(clippy::result_large_err)]
pub async fn list_dynamic_parameters(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<Vec<metadata::DynSystemParamView>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    state.authorizer.enforce(&claims, Resource::Organization(common::OrgId::new(org_id)), Action::Read).await.map_err(authn::forbidden)?;
    let params = metadata::DynSystemParams::new(state.db_pool.clone());
    params.list().await.map(Json).map_err(crate::model_catalog::error_response)
}

#[derive(Debug, serde::Deserialize)]
pub struct DynamicParameterUpdate {
    pub value: serde_json::Value,
}

/// `PUT /orgs/{id}/dynamic-parameters/{key}` -- `Admin` on the organization. The value is validated
/// against the parameter's own registry definition (type, bounds); the next reader sees it without a restart.
#[allow(clippy::result_large_err)]
pub async fn put_dynamic_parameter(State(state): State<AppState>, headers: HeaderMap, Path((org_id, key)): Path<(Uuid, String)>, Json(request): Json<DynamicParameterUpdate>) -> Result<Json<metadata::DynSystemParamView>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = crate::model_catalog::require_admin(&state, claims, org_id, None).await?;
    let params = metadata::DynSystemParams::new(state.db_pool.clone());
    let view = params.set_checked(&key, request.value, &claims.subject).await.map_err(crate::model_catalog::error_response)?;
    crate::model_catalog::record(&state, org_id, None, "dynamic_parameter_changed", &claims.subject).await;
    Ok(Json(view))
}

/// `DELETE /orgs/{id}/agent-run-journal/entries` -- "Delete journals" (REQ-ARJ-004): every journal entry of every run of the organization,
/// bodies and index rows; the runs stay. `Admin` on the organization, and a person: an agent does not delete the record of what agents did.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn delete_journals(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<serde_json::Value>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = crate::model_catalog::require_admin(&state, claims, org_id, None).await?;
    if token_kind(&state, &headers).await == "agent" {
        return Err((StatusCode::FORBIDDEN, "only a person may delete run journals").into_response());
    }
    let deleted = crate::agent_run_journal_retention::purge_organization(&state.db_pool, &state.blob_store, org_id)
        .await
        .map_err(|error| crate::model_catalog::error_response(Error::Other(error.to_string())))?;
    crate::model_catalog::record(&state, org_id, None, "agent_run_journals_deleted", &claims.subject).await;
    Ok(Json(serde_json::json!({ "deleted": deleted })))
}

#[cfg(test)]
mod progress_event_tests {
    use super::progress_event_data;
    use crate::agent_run_journal::Masker;
    use serde_json::json;

    #[test]
    fn progress_projection_is_bounded_to_safe_fields_and_event_types() {
        let masker = Masker::new(["pat_live_secret_123456".to_owned()]);
        let waiting = progress_event_data("command_waiting", &json!({
            "command": ["cargo", "--token", "arbitrary-secret", "--token", "-arbitrary-secret", "--api-key", "arbitrary", "API_TOKEN=another-secret", "--verbose"],
            "waited_seconds": 7,
            "last_progress": "cpu",
            "quiet_seconds": 2,
            "output": "must not be projected",
        }), &masker).expect("waiting event is projected");
        assert_eq!(waiting.get("waited_seconds"), Some(&serde_json::json!(7)));
        assert!(waiting.get("output").is_none());
        assert!(!waiting.to_string().contains("arbitrary-secret"));
        assert!(!waiting.to_string().contains("-arbitrary-secret"));
        assert!(!waiting.to_string().contains("arbitrary"));
        assert!(!waiting.to_string().contains("another-secret"));
        assert!(!waiting.to_string().contains("pat_live_secret_123456"));
        assert!(progress_event_data("check_started", &json!({"command": ["cargo"], "secret": "x"}), &masker).is_some());
        assert!(progress_event_data("check_finished", &json!({"command": ["cargo"], "exit_code": 0, "output": "x"}), &masker).is_some());
        assert!(progress_event_data("started", &json!({"model": "x"}), &masker).is_none());
    }
}
