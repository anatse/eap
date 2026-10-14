//! Administrator REST for providers, model deployments and runtimes
//! (`model-provider-admin`, REQ-MPA-001/002).
//!
//! Every route needs `Action::Admin` on the entity's organization -- the role
//! that already governs structural changes inside an organization. A refused
//! attempt is recorded too. The record carries who and what was asked, never a
//! request body: a body could hold a key pasted into the wrong field, and the
//! audit trail must not become where it leaks.

use crate::{authn, events, outbox, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use common::{Error, OrgId, SecretId};
use metadata::{CatalogEntity, CatalogKind, NewDeploymentDiagnosticUsageReservation};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

type RoleAdmissionRow = (bool, Value, chrono::DateTime<chrono::Utc>, String, i32, i32, String);
type ProbeVerificationRow = (bool, Value, chrono::DateTime<chrono::Utc>, String, Option<String>, Option<String>, bool, Option<i64>, Option<i64>);
type ModelCredentialRunRow = (Uuid, String, Option<String>, Option<Uuid>, Option<i32>, Option<String>, Option<String>, Option<i32>, Option<String>, Option<i32>);

struct DeploymentBudgetUsage {
    used: u128,
    reserved: u128,
    unknown: usize,
}

pub(crate) struct ManagedDeploymentBudget {
    pub available: bool,
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
    /// `(max_output_tokens, token_limit)` of a stored configuration whose one response is larger than the whole limit
    /// (REQ-PLW-020): no request of it can ever be admitted, so it is not dispatched and not made to wait.
    pub incompatible: Option<(i64, i64)>,
}

/// A deployment version written before the save-time check (or by an older server) can have a response limit
/// larger than its token limit. It is reported, not repaired: no usage or history is touched.
pub(crate) fn budget_config_conflict(body: &Value) -> Option<(i64, i64)> {
    let limit = body.get("token_limit").and_then(Value::as_i64)?;
    let max_output = body.get("max_output_tokens").and_then(Value::as_i64)?;
    (max_output > limit).then_some((max_output, limit))
}

// Each expiry index is guarded by a comparison with the vector length.
#[allow(clippy::indexing_slicing)]
fn deployment_budget_retry_at(
    snapshot: &metadata::DeploymentTokenBudgetSnapshot,
    usage: &DeploymentBudgetUsage,
    token_limit: i64,
    window_seconds: i64,
    needed_tokens: u128,
) -> Option<chrono::DateTime<chrono::Utc>> {
    // A request larger than the whole limit can never fit, so no window expiry helps: refuse without a retry time.
    if needed_tokens > token_limit as u128 {
        return None;
    }
    let fits = |known_used: u128, unknown_left: usize| {
        unknown_left == 0 && known_used.saturating_add(usage.reserved).saturating_add(needed_tokens) <= token_limit as u128
    };
    if fits(usage.used, usage.unknown) {
        return Some(snapshot.now);
    }
    let is_unknown = |event: &metadata::DeploymentTokenUsageEvent| {
        event.request_state == "unknown" || event.is_unknown || event.input_tokens.is_none_or(|tokens| tokens < 0) || event.output_tokens.is_none_or(|tokens| tokens < 0)
    };
    let event_tokens = |event: &metadata::DeploymentTokenUsageEvent| {
        u128::try_from(event.input_tokens.unwrap_or_default()).unwrap_or_default()
            .saturating_add(u128::try_from(event.output_tokens.unwrap_or_default()).unwrap_or_default())
    };
    let expiry = |event: &metadata::DeploymentTokenUsageEvent| {
        chrono::Duration::try_seconds(window_seconds).and_then(|window| event.server_recorded_at.checked_add_signed(window))
    };
    let mut expiries = snapshot.events.iter().filter(|event| event.request_state != "reserved").filter_map(|event| expiry(event).map(|at| (at, Some(event), None)))
        .chain(snapshot.diagnostic_events.iter().filter(|event| event.request_state != "reserved").filter_map(|event| event.server_recorded_at.and_then(|recorded| chrono::Duration::try_seconds(window_seconds).and_then(|window| recorded.checked_add_signed(window))).map(|at| (at, None, Some(event)))))
        .collect::<Vec<_>>();
    expiries.sort_by_key(|(at, _, _)| *at);
    let mut known_used = usage.used;
    let mut unknown_left = usage.unknown;
    let mut index = 0;
    while index < expiries.len() {
        let at = expiries[index].0;
        while index < expiries.len() && expiries[index].0 == at {
            if let Some(event) = expiries[index].1 {
                if is_unknown(event) { unknown_left = unknown_left.saturating_sub(1); }
                else { known_used = known_used.saturating_sub(event_tokens(event)); }
            } else if let Some(event) = expiries[index].2 {
                if event.request_state == "unknown" { unknown_left = unknown_left.saturating_sub(1); }
                else { known_used = known_used.saturating_sub(u128::try_from(event.input_tokens.unwrap_or_default()).unwrap_or_default().saturating_add(u128::try_from(event.output_tokens.unwrap_or_default()).unwrap_or_default())); }
            }
            index += 1;
        }
        if fits(known_used, unknown_left) { return Some(at); }
    }
    None
}

fn deployment_budget_usage(
    snapshot: &metadata::DeploymentTokenBudgetSnapshot,
    max_output_tokens: i64,
) -> DeploymentBudgetUsage {
    let tokens_or_zero = |tokens: Option<i64>| match tokens {
        Some(tokens) if tokens >= 0 => tokens as u128,
        _ => 0,
    };
    let is_unknown = |event: &metadata::DeploymentTokenUsageEvent| {
        event.request_state == "unknown"
            || event.is_unknown
            || event.input_tokens.is_none_or(|tokens| tokens < 0)
            || event.output_tokens.is_none_or(|tokens| tokens < 0)
    };
    let event_tokens = |event: &metadata::DeploymentTokenUsageEvent| {
        tokens_or_zero(event.input_tokens).saturating_add(tokens_or_zero(event.output_tokens))
    };
    let used = snapshot
        .events
        .iter()
        .filter(|event| event.request_state == "known" && !is_unknown(event))
        .fold(0_u128, |total, event| {
            total.saturating_add(event_tokens(event))
        })
        .saturating_add(
            snapshot
                .diagnostic_events
                .iter()
                .filter(|event| event.request_state == "known")
                .fold(0_u128, |total, event| {
                    total
                        .saturating_add(tokens_or_zero(event.input_tokens))
                        .saturating_add(tokens_or_zero(event.output_tokens))
                }),
        );
    let reserved = snapshot
        .events
        .iter()
        .filter(|event| event.request_state == "reserved")
        .fold(0_u128, |total, event| {
            let tokens = if event.reserved_tokens > 0 {
                event.reserved_tokens
            } else {
                event
                    .estimated_input_tokens
                    .saturating_add(max_output_tokens)
            };
            total.saturating_add(tokens as u128)
        })
        .saturating_add(
            snapshot
                .diagnostic_events
                .iter()
                .filter(|event| event.request_state == "reserved")
                .fold(0_u128, |total, event| {
                    total.saturating_add(event.reserved_tokens as u128)
                }),
        );
    let diagnostic_unknown = snapshot
        .diagnostic_events
        .iter()
        .filter(|event| {
            event.request_state == "unknown"
                || (event.request_state == "known"
                    && (event.input_tokens.is_none() || event.output_tokens.is_none()))
        })
        .count();
    let unknown = snapshot
        .events
        .iter()
        .filter(|event| {
            event.request_state == "unknown"
                || (event.request_state == "known" && is_unknown(event))
        })
        .count()
        .saturating_add(diagnostic_unknown);
    DeploymentBudgetUsage {
        used,
        reserved,
        unknown,
    }
}

/// REQ-ACI-026 (ACI 5.1): when a refused admission may next be re-estimated, from the same window the budget endpoint
/// reads. `None` when the window has no event that frees room.
pub(crate) async fn admission_retry_at(
    state: &AppState,
    deployment_id: Uuid,
    token_limit: i64,
    window_seconds: i64,
    max_output_tokens: i64,
    needed_tokens: u128,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, Error> {
    let snapshot = state.agent_runs.deployment_usage_window(deployment_id, window_seconds).await?;
    let usage = deployment_budget_usage(&snapshot, max_output_tokens);
    Ok(deployment_budget_retry_at(&snapshot, &usage, token_limit, window_seconds, needed_tokens))
}

pub(crate) async fn managed_deployment_budget_available(
    state: &AppState,
    id: Uuid,
) -> Result<Option<ManagedDeploymentBudget>, Error> {
    let entity = state.model_catalog.get(id).await?;
    if entity.kind != CatalogKind::Deployment {
        return Err(Error::InvalidInput(
            "managed run binding is not a model deployment".into(),
        ));
    }
    let Some((token_limit, window_seconds)) =
        entity.body.get("token_limit").and_then(Value::as_i64).zip(
            entity
                .body
                .get("token_window_seconds")
                .and_then(Value::as_i64),
        )
    else {
        return Ok(None);
    };
    let max_output_tokens = entity.body.get("max_output_tokens").and_then(Value::as_i64).unwrap_or_default();
    let snapshot = state
        .agent_runs
        .deployment_usage_window(id, window_seconds)
        .await?;
    let usage = deployment_budget_usage(&snapshot, max_output_tokens);
    let retry_at = deployment_budget_retry_at(&snapshot, &usage, token_limit, window_seconds, 1);
    let incompatible = budget_config_conflict(&entity.body);
    Ok(Some(ManagedDeploymentBudget {
        available: incompatible.is_none() && usage.unknown == 0 && usage.used.saturating_add(usage.reserved) < token_limit as u128,
        retry_at,
        incompatible,
    }))
}

struct CatalogDiagnosticBudget {
    repository: std::sync::Arc<dyn metadata::AgentRunRepository>,
    deployment_id: Uuid,
    operation_id: Uuid,
    token_limit: Option<i64>,
    window_seconds: Option<i64>,
}

#[async_trait::async_trait]
impl crate::model_verify::DiagnosticRequestBudget for CatalogDiagnosticBudget {
    async fn reserve(&self, origin: &str, reserved_tokens: i64) -> Result<crate::model_verify::DiagnosticReservation, String> {
        use crate::model_verify::DiagnosticReservation::{Admitted, Denied};
        // REQ-PLW-020: a request larger than the whole limit never fits, so it is refused as such: no model call, no wait.
        if let Some(limit) = self.token_limit.filter(|limit| reserved_tokens > *limit) {
            return Ok(Denied {
                code: "request_too_large",
                detail: format!("the request needs {reserved_tokens} tokens (input estimate plus response limit), more than the whole deployment token limit of {limit}; waiting for a new window does not help"),
            });
        }
        let key = Uuid::new_v4().to_string();
        let admitted = self.repository.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: self.deployment_id,
            operation_id: self.operation_id,
            request_key: key.clone(),
            origin: origin.to_owned(),
            reserved_tokens,
        }, self.token_limit, self.window_seconds).await.map_err(|error| error.to_string())?;
        if admitted {
            return Ok(Admitted(key));
        }
        // REQ-PLW-021: the window is busy. The refusal names the reserve and what is left, or says there is no estimate.
        let remaining = match (self.token_limit, self.window_seconds) {
            (Some(limit), Some(window_seconds)) => self.repository.deployment_usage_window(self.deployment_id, window_seconds).await.ok().map(|snapshot| {
                let usage = deployment_budget_usage(&snapshot, 0);
                (limit, (limit.max(0) as u128).saturating_sub(usage.used.saturating_add(usage.reserved)), usage.unknown)
            }),
            _ => None,
        };
        let detail = match remaining {
            Some((limit, left, 0)) => format!("the request needs {reserved_tokens} tokens; the deployment token window has {left} of {limit} left"),
            Some((limit, left, unknown)) => format!("the request needs {reserved_tokens} tokens; the deployment token window has at most {left} of {limit} left and {unknown} request(s) in it have unknown usage"),
            None => format!("the request needs {reserved_tokens} tokens; the window remainder could not be estimated"),
        };
        Ok(Denied { code: "token_budget", detail })
    }

    async fn report(&self, request_key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<(), String> {
        let mut last_error = None;
        for _ in 0..2 {
            match self.repository.record_diagnostic_usage(self.deployment_id, request_key, input_tokens, output_tokens).await {
                Ok(_) => return Ok(()),
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        Err(last_error.unwrap_or_else(|| "diagnostic usage report failed".into()))
    }
}

#[derive(Debug, Serialize)]
pub struct EntityResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    pub kind: &'static str,
    pub slug: String,
    pub version: i32,
    pub body: Value,
    pub created_by: String,
    pub changed_by: String,
    pub changed_at: chrono::DateTime<chrono::Utc>,
}

impl From<CatalogEntity> for EntityResponse {
    fn from(entity: CatalogEntity) -> Self {
        Self {
            id: entity.id,
            org_id: entity.org_id,
            kind: entity.kind.as_str(),
            slug: entity.slug,
            version: entity.version,
            body: entity.body,
            created_by: entity.created_by,
            changed_by: entity.changed_by,
            changed_at: entity.changed_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateRequest {
    pub kind: String,
    pub slug: String,
    pub body: Value,
    /// Enable a deployment that has not passed its verification, on the
    /// administrator's own responsibility. Recorded, with the reason.
    #[serde(default)]
    pub accept_unverified: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NewVersionRequest {
    pub expected_version: i32,
    pub body: Value,
    #[serde(default)]
    pub accept_unverified: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub kind: Option<String>,
    /// REQ-MCC-002: deleted entities are left out unless asked for.
    #[serde(default)]
    pub include_deleted: bool,
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
fn validate_profile_identity(kind: CatalogKind, body: &Value) -> Result<(), Response> {
    if kind != CatalogKind::Profile {
        return Ok(());
    }
    for field in ["display_name", "purpose"] {
        if body.get(field).and_then(Value::as_str).is_none_or(|value| value.trim().is_empty()) {
            return Err(error_response(Error::InvalidInput(format!("profile {field} must not be empty"))));
        }
    }
    Ok(())
}

pub(crate) fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden").into_response(),
        other => {
            tracing::error!(error = %other, "model catalog request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Best effort, like every other outbox publisher here: the change itself has
/// already committed and must not fail because this write did.
pub(crate) async fn record(state: &AppState, org_id: Uuid, entity: Option<&CatalogEntity>, action: &str, actor: &str) {
    let event = events::ModelCatalogChanged {
        org_id: org_id.to_string(),
        entity_id: entity.map(|e| e.id.to_string()),
        kind: entity.map(|e| e.kind.as_str().to_owned()),
        slug: entity.map(|e| e.slug.clone()),
        version: entity.map(|e| e.version),
        action: action.to_owned(),
        actor: actor.to_owned(),
        occurred_at: chrono::Utc::now().to_rfc3339(),
        run_id: None,
    };
    let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
    let key = entity.map(|e| e.id.to_string()).unwrap_or_else(|| org_id.to_string());
    if let Err(error) = outbox::record_event(&state.db_pool, org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &key, &payload).await {
        tracing::error!(%error, %org_id, action, "failed to record the model catalog event in the outbox");
    }
}

/// Requires `Admin` on the organization. A refusal is audited before it is
/// returned. Callers authenticate first, so that an anonymous request learns
/// nothing -- not even whether an id exists.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub(crate) async fn require_admin(state: &AppState, claims: auth::Claims, org_id: Uuid, entity: Option<&CatalogEntity>) -> Result<auth::Claims, Response> {
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Admin).await {
        record(state, org_id, entity, "denied", &claims.subject).await;
        return Err(authn::forbidden(error));
    }
    Ok(claims)
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn list(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Query(query): Query<ListQuery>) -> Result<Json<Vec<EntityResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    require_admin(&state, claims, org_id, None).await?;
    let kind = query.kind.as_deref().map(CatalogKind::parse).transpose().map_err(error_response)?;
    let entities = if query.include_deleted {
        state.model_catalog.list_with_deleted(Some(org_id), kind).await
    } else {
        state.model_catalog.list(Some(org_id), kind).await
    }.map_err(error_response)?;
    Ok(Json(entities.into_iter().map(EntityResponse::from).collect()))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn create(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Json(request): Json<CreateRequest>) -> Result<(StatusCode, Json<EntityResponse>), Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    let kind = CatalogKind::parse(&request.kind).map_err(error_response)?;
    validate_profile_identity(kind, &request.body)?;
    require_platform_secret(&state, org_id, kind, &request.body).await?;
    require_known_skill_tools(kind, &request.body)?;
    require_known_process_stages(kind, &request.body)?;
    check_assignment(&state, org_id, kind, &request.body).await?;
    let verified_image;
    let request_body = if kind == CatalogKind::Image {
        verified_image = verified_image_body(&state, org_id, &request.body, None).await?;
        &verified_image
    } else {
        &request.body
    };
    let gate = verification_gate(&state, org_id, kind, None, &request.body, request.accept_unverified).await?;
    // An assignment has no name of its own worth typing: it is named by what it says.
    let slug = if kind == CatalogKind::Assignment && request.slug.trim().is_empty() { assignment_slug(&request.body) } else { request.slug.clone() };
    let entity = state.model_catalog.create(org_id, kind, &slug, request_body, &claims.subject).await.map_err(error_response)?;
    if let Gate::Override(hash) = gate {
        accept_unverified(&state, &entity, &hash, &claims.subject, request.reason.as_deref().unwrap_or("accepted by the administrator")).await;
    }
    record(&state, org_id, Some(&entity), "created", &claims.subject).await;
    Ok((StatusCode::CREATED, Json(entity.into())))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<EntityResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    Ok(Json(entity.into()))
}

/// `DELETE /model-catalog/{id}` -- `Admin` on the organization, human credentials (model-catalog-cleanup, REQ-MCC-002/003): the
/// entity is marked deleted by a new version and the history stays. 409 names what still refers to it.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<EntityResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let current = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, current.org_id, Some(&current)).await?;
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return Err((StatusCode::FORBIDDEN, "only a person may delete a model catalog entity").into_response());
    }
    let entity = state.model_catalog.delete(id, current.version, &claims.subject).await.map_err(error_response)?;
    record(&state, entity.org_id, Some(&entity), "deleted", &claims.subject).await;
    Ok(Json(entity.into()))
}

/// Current shared token-window state for an organization-owned deployment.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn budget(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    if entity.kind != CatalogKind::Deployment {
        return Err(error_response(Error::NotFound("deployment not found".into())));
    }
    state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(entity.org_id)), Action::Read)
        .await.map_err(authn::forbidden)?;

    let token_limit = entity.body.get("token_limit").and_then(Value::as_i64);
    let window_seconds = entity.body.get("token_window_seconds").and_then(Value::as_i64);
    let max_output_tokens = entity.body.get("max_output_tokens").and_then(Value::as_i64).unwrap_or_default();
    let Some((token_limit, window_seconds)) = token_limit.zip(window_seconds) else {
        let history_started_at = state.agent_runs.deployment_usage_history_started_at(id).await.map_err(error_response)?;
        return Ok(Json(serde_json::json!({
            "status":"disabled", "deployment_catalog_entity_id":id, "token_limit":null,
            "token_window_seconds":null, "used_tokens":null, "remaining_tokens":null,
            "unknown_events":0, "next_expiry_at":null, "retry_at":null,
            "history_started_at":history_started_at, "history_complete":false, "approximate_mode":false
        })));
    };
    let snapshot = state.agent_runs.deployment_usage_window(id, window_seconds).await.map_err(error_response)?;
    let usage = deployment_budget_usage(&snapshot, max_output_tokens);
    let used = usage.used;
    let reserved = usage.reserved;
    let unknown = usage.unknown;
    let conflict = budget_config_conflict(&entity.body);
    let status = if conflict.is_some() { "incompatible" } else if unknown > 0 { "unknown" } else if used.saturating_add(reserved) >= token_limit as u128 { "exhausted" } else { "available" };
    let remaining = if status == "unknown" { 0 } else { (token_limit as u128).saturating_sub(used).saturating_sub(reserved).min(i64::MAX as u128) as i64 };
    let expiry = |event: &metadata::DeploymentTokenUsageEvent| {
        chrono::Duration::try_seconds(window_seconds).and_then(|window| event.server_recorded_at.checked_add_signed(window))
    };
    let diagnostic_expiries = snapshot.diagnostic_events.iter().filter(|e| e.request_state != "reserved")
        .filter_map(|e| e.server_recorded_at.and_then(|at| chrono::Duration::try_seconds(window_seconds).and_then(|window| at.checked_add_signed(window))));
    let next_expiry = snapshot.events.iter().filter(|event| event.request_state != "reserved").filter_map(expiry).chain(diagnostic_expiries).min();
    let retry_at = deployment_budget_retry_at(&snapshot, &usage, token_limit, window_seconds, 1);
    Ok(Json(serde_json::json!({
        "status":status, "deployment_catalog_entity_id":id, "token_limit":token_limit,
        "token_window_seconds":window_seconds, "used_tokens":used.min(i64::MAX as u128) as i64,
        "remaining_tokens":remaining, "reserved_tokens":reserved, "unknown_events":unknown,
        "next_expiry_at":next_expiry, "retry_at":retry_at,
        "history_started_at":snapshot.history_started_at, "history_complete":false,
        "approximate_mode":true,
        "approximation_warning":"Оценка input токенов приблизительная, поддержка output cap провайдером не подтверждена; размер перерасхода не гарантируется.",
        "max_output_tokens":conflict.map(|(max_output, _)| max_output),
    })))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn new_version(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(request): Json<NewVersionRequest>) -> Result<Json<EntityResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let current = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, current.org_id, Some(&current)).await?;
    validate_profile_identity(current.kind, &request.body)?;
    require_platform_secret(&state, current.org_id, current.kind, &request.body).await?;
    require_known_skill_tools(current.kind, &request.body)?;
    require_known_process_stages(current.kind, &request.body)?;
    check_assignment(&state, current.org_id, current.kind, &request.body).await?;
    let verified_image;
    let request_body = if current.kind == CatalogKind::Image {
        verified_image = verified_image_body(&state, current.org_id, &request.body, Some(&current.body)).await?;
        &verified_image
    } else {
        &request.body
    };
    let gate = verification_gate(&state, current.org_id, current.kind, Some(&current), &request.body, request.accept_unverified).await?;
    let entity = state.model_catalog.new_version(id, request.expected_version, request_body, &claims.subject).await.map_err(error_response)?;
    if current.kind == CatalogKind::Deployment {
        // A catalog version can raise a quota or turn it off. Wake durable
        // budget waits in the database itself; periodic reconciliation then
        // covers a controller or event-bus outage.
        if let Err(error) = sqlx::query("UPDATE managed_job_intent SET budget_retry_at = now(), updated_at = now() WHERE state = 'waiting_budget'")
            .execute(&state.db_pool).await
        {
            tracing::error!(%error, deployment_id = %id, "failed to wake managed budget waits after deployment change");
        }
    }
    if let Gate::Override(hash) = gate {
        accept_unverified(&state, &entity, &hash, &claims.subject, request.reason.as_deref().unwrap_or("accepted by the administrator")).await;
    }
    record(&state, entity.org_id, Some(&entity), "versioned", &claims.subject).await;
    Ok(Json(entity.into()))
}

/// `GET /orgs/{id}/agent-images` -- the organization's registered agent images, readable by any member (REQ-ARI-005): the picker a
/// profile is made from. Writing stays on the admin-only catalog routes. A deleted image is left out.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn list_images(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<Vec<EntityResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Read).await.map_err(authn::forbidden)?;
    let images = state.model_catalog.list(Some(org_id), Some(CatalogKind::Image)).await.map_err(error_response)?;
    Ok(Json(images.into_iter().map(EntityResponse::from).collect()))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StackTags {
    pub tags: Vec<String>,
}

/// `GET /orgs/{id}/stack-tags` -- the organization's dictionary of stack tags (REQ-ARI-004), readable by any member.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn get_stack_tags(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<StackTags>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Read).await.map_err(authn::forbidden)?;
    let tags = state.model_catalog.stack_tags(org_id).await.map_err(error_response)?;
    Ok(Json(StackTags { tags }))
}

/// `PUT /orgs/{id}/stack-tags` -- replaces the dictionary; `Admin` on the organization.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn put_stack_tags(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Json(request): Json<StackTags>) -> Result<Json<StackTags>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    let tags = state.model_catalog.set_stack_tags(org_id, &request.tags).await.map_err(error_response)?;
    record(&state, org_id, None, "stack_tags_changed", &claims.subject).await;
    Ok(Json(StackTags { tags }))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn history(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Vec<EntityResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let current = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, current.org_id, Some(&current)).await?;
    let versions = state.model_catalog.history(id).await.map_err(error_response)?;
    Ok(Json(versions.into_iter().map(EntityResponse::from).collect()))
}



#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod profile_identity_tests {
    use super::*;

    #[test]
    fn a_profile_needs_a_display_name_and_purpose() {
        let kind = CatalogKind::Profile;
        let missing = serde_json::json!({});
        assert_eq!(validate_profile_identity(kind, &missing).unwrap_err().status(), StatusCode::BAD_REQUEST);

        let blank = serde_json::json!({"display_name": "  ", "purpose": "coding"});
        assert_eq!(validate_profile_identity(kind, &blank).unwrap_err().status(), StatusCode::BAD_REQUEST);

        let valid = serde_json::json!({"display_name": "Code worker", "purpose": "Implement repository tasks"});
        assert!(validate_profile_identity(kind, &valid).is_ok());
    }

    #[test]
    fn non_profile_catalog_entities_do_not_require_profile_metadata() {
        assert!(validate_profile_identity(CatalogKind::Provider, &serde_json::json!({})).is_ok());
    }
}

// ---- provider keys (REQ-MPA-003) -------------------------------------------
//
// A key is entered once, encrypted into the platform SecretStore, and from then
// on exists only as a name and a version. Nothing below returns it, logs it or
// puts it in the audit event.

#[derive(Debug, Deserialize)]
pub struct PutSecretRequest {
    pub value: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct SecretRefResponse {
    pub name: String,
    pub version: i32,
    pub updated_by: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

fn valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && bytes.first().is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A secret event: the name goes in `slug`, there is no entity.
async fn record_secret(state: &AppState, org_id: Uuid, name: &str, version: Option<i32>, action: &str, actor: &str) {
    let event = events::ModelCatalogChanged {
        org_id: org_id.to_string(),
        entity_id: None,
        kind: Some("secret".to_owned()),
        slug: Some(name.to_owned()),
        version,
        action: action.to_owned(),
        actor: actor.to_owned(),
        occurred_at: chrono::Utc::now().to_rfc3339(),
        run_id: None,
    };
    let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
    if let Err(error) = outbox::record_event(&state.db_pool, org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &format!("secret:{name}"), &payload).await {
        tracing::error!(%error, %org_id, action, "failed to record the model catalog secret event in the outbox");
    }
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn list_secrets(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<Vec<SecretRefResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    require_admin(&state, claims, org_id, None).await?;
    let rows = sqlx::query_as::<_, SecretRefResponse>("SELECT name, version, updated_by, updated_at FROM catalog_secret WHERE org_id = $1 ORDER BY name")
        .bind(org_id)
        .fetch_all(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    Ok(Json(rows))
}

/// Creates the secret, or rotates it: the same name gets a new SecretStore
/// entry and a higher version, and the old entry is deleted after the switch.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn put_secret(State(state): State<AppState>, headers: HeaderMap, Path((org_id, name)): Path<(Uuid, String)>, Json(request): Json<PutSecretRequest>) -> Result<Json<SecretRefResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    if !valid_secret_name(&name) {
        return Err(error_response(Error::InvalidInput("secret name must be 1-63 characters of lowercase letters, digits and dashes".into())));
    }
    if request.value.is_empty() || request.value.len() > 8 * 1024 {
        return Err(error_response(Error::InvalidInput("secret value must be 1 byte to 8 KiB".into())));
    }
    let new_id = state.secret_store.put_secret(request.value.as_bytes()).await.map_err(error_response)?;
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            let _ = state.secret_store.delete_secret(new_id).await;
            return Err(error_response(Error::Other(e.to_string())));
        }
    };
    let previous: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 FOR UPDATE")
        .bind(org_id)
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    let written = sqlx::query_as::<_, SecretRefResponse>(
        "INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, $4, $4) \
         ON CONFLICT (org_id, name) DO UPDATE SET secret_id = EXCLUDED.secret_id, version = catalog_secret.version + 1, updated_by = EXCLUDED.updated_by, updated_at = now() \
         RETURNING name, version, updated_by, updated_at",
    )
    .bind(org_id)
    .bind(&name)
    .bind(new_id.as_uuid())
    .bind(&claims.subject)
    .fetch_one(&mut *tx)
    .await;
    let row = match written {
        Ok(row) => row,
        Err(e) => {
            let _ = state.secret_store.delete_secret(new_id).await;
            return Err(error_response(Error::Other(e.to_string())));
        }
    };
    if let Err(e) = tx.commit().await {
        let _ = state.secret_store.delete_secret(new_id).await;
        return Err(error_response(Error::Other(e.to_string())));
    }
    if let Some((old,)) = previous
        && old != new_id.as_uuid()
            && let Err(error) = state.secret_store.delete_secret(SecretId::new(old)).await {
                tracing::warn!(%error, "failed to delete a rotated model catalog secret");
            }
    record_secret(&state, org_id, &name, Some(row.version), if row.version == 1 { "secret_set" } else { "secret_rotated" }, &claims.subject).await;
    Ok(Json(row))
}

/// Revokes: the key leaves the SecretStore, so it can no longer be resolved.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn delete_secret(State(state): State<AppState>, headers: HeaderMap, Path((org_id, name)): Path<(Uuid, String)>) -> Result<StatusCode, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    let removed: Option<(Uuid, i32)> = sqlx::query_as("DELETE FROM catalog_secret WHERE org_id = $1 AND name = $2 RETURNING secret_id, version")
        .bind(org_id)
        .bind(&name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    let Some((secret_id, version)) = removed else {
        return Err(error_response(Error::NotFound(format!("secret {name}"))));
    };
    state.secret_store.delete_secret(SecretId::new(secret_id)).await.map_err(error_response)?;
    record_secret(&state, org_id, &name, Some(version), "secret_revoked", &claims.subject).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The tools a deployment's skills profile chooses, checked against the tools the
/// platform really has (`model-skill-binding` REQ-MSB-003). Names are written the
/// way the worker matches them, `mcp__<registered name>`: a bare or misspelt name
/// would match nothing and leave the model without that tool and without an error.
/// Returns the reason the list is refused, or `None` when it is acceptable.
pub(crate) fn skill_tool_problem(body: &Value, registered: &[String]) -> Option<String> {
    let tools = body.get("skills")?.get("tools")?.as_array()?;
    let mut seen: Vec<&str> = Vec::new();
    for tool in tools {
        let Some(name) = tool.as_str() else {
            return Some("skills.tools must be a list of tool names (text)".to_owned());
        };
        let known = name.strip_prefix("mcp__").is_some_and(|bare| registered.iter().any(|r| r == bare));
        if !known {
            return Some(format!("skills.tools names {name}, which is not a tool of this platform (write tools as mcp__<name>, for example mcp__get_requirement)"));
        }
        if seen.contains(&name) {
            return Some(format!("skills.tools names {name} twice"));
        }
        seen.push(name);
    }
    None
}

/// Applies [`skill_tool_problem`] to a deployment about to be written.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub(crate) fn require_known_skill_tools(kind: CatalogKind, body: &Value) -> Result<(), Response> {
    // A deployment names its tools under `skills.tools`; a skill set names them at the top.
    let subject = match kind {
        CatalogKind::Deployment => body.clone(),
        CatalogKind::Skillset => serde_json::json!({ "skills": { "tools": body.get("tools").cloned().unwrap_or(Value::Null) } }),
        _ => return Ok(()),
    };
    let registered: Vec<String> = agentgw::AgentGateway::registered_tool_names().into_iter().map(|tool| tool.name).collect();
    match skill_tool_problem(&subject, &registered) {
        Some(problem) => Err(error_response(Error::InvalidInput(problem))),
        None => Ok(()),
    }
}

/// agent-coding-iteration REQ-ACI-019: a `process-definition`'s stages name a
/// `platform` primitive or `model` tools the platform really has -- the
/// cross-reference check `metadata::model_catalog::validate_body` cannot do
/// itself (it does not know the controller's primitive list or agentgw's
/// tool registry, the same crate-boundary reason `skill_tool_problem` above
/// is a server-side check, not a metadata one). Whether a stage's `skills`
/// name an existing skill set is checked already, by `require_references`
/// (the same mechanism `skills.set` uses), not here.
pub(crate) fn process_stage_problem(body: &Value, registered_tools: &[String]) -> Option<String> {
    let stages = body.get("stages")?.as_array()?;
    for stage in stages {
        let name = stage.get("name").and_then(Value::as_str).unwrap_or("");
        if stage.get("kind").and_then(Value::as_str) == Some("platform")
            && !agent_controller_core::KNOWN_PLATFORM_STAGE_NAMES.contains(&name)
        {
            return Some(format!(
                "stage {name} names a platform primitive the controller does not have (known: {})",
                agent_controller_core::KNOWN_PLATFORM_STAGE_NAMES.join(", ")
            ));
        }
        let Some(tools) = stage.get("tools").and_then(Value::as_array) else { continue };
        for tool in tools {
            let Some(tool_name) = tool.as_str() else {
                return Some(format!("stage {name} names a tool that is not text"));
            };
            let known = tool_name.strip_prefix("mcp__").is_some_and(|bare| registered_tools.iter().any(|r| r == bare));
            if !known {
                return Some(format!("stage {name} names {tool_name}, which is not a tool of this platform (write tools as mcp__<name>)"));
            }
        }
    }
    None
}

/// Applies [`process_stage_problem`] to a `process-definition` about to be written.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub(crate) fn require_known_process_stages(kind: CatalogKind, body: &Value) -> Result<(), Response> {
    if kind != CatalogKind::Process {
        return Ok(());
    }
    let registered: Vec<String> = agentgw::AgentGateway::registered_tool_names().into_iter().map(|tool| tool.name).collect();
    match process_stage_problem(body, &registered) {
        Some(problem) => Err(error_response(Error::InvalidInput(problem))),
        None => Ok(()),
    }
}

/// A provider that points at a platform-held key must point at one that exists
/// in its own organization: a typo would otherwise surface only when a Job starts.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub(crate) async fn require_platform_secret(state: &AppState, org_id: Uuid, kind: CatalogKind, body: &Value) -> Result<(), Response> {
    if !matches!(kind, CatalogKind::Provider | CatalogKind::Registry) {
        return Ok(());
    }
    let secret = &body["secret_ref"];
    if secret["store"].as_str() != Some("platform") {
        return Ok(());
    }
    let name = secret["name"].as_str().unwrap_or_default();
    let found: Option<(i32,)> = sqlx::query_as("SELECT version FROM catalog_secret WHERE org_id = $1 AND name = $2")
        .bind(org_id)
        .bind(name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    if found.is_none() {
        return Err(error_response(Error::InvalidInput(format!("secret {name} does not exist in this organization: enter the key first"))));
    }
    Ok(())
}

// ---- agent images: the registry has the manifest (REQ-ARI-002) --------------

/// Why a registry's credentials cannot be used (the secret is not where or what it must be), or a failure of the platform itself.
enum RegistryCredentialsError {
    Unusable(String),
    Internal(Response),
}

/// The registry's pull credentials, when it has any: a platform secret holding `username:password`, split at the FIRST colon (a password
/// may hold colons). A secret held outside the platform cannot be read here, and an image of such a registry cannot be verified.
async fn registry_credentials_core(state: &AppState, org_id: Uuid, registry: &Value) -> Result<Option<crate::oci_registry::Credentials>, RegistryCredentialsError> {
    let secret = &registry["secret_ref"];
    if secret.is_null() {
        return Ok(None);
    }
    if secret["store"].as_str() != Some("platform") {
        return Err(RegistryCredentialsError::Unusable("its credentials are held outside the platform, which cannot read them".to_owned()));
    }
    let name = secret["name"].as_str().unwrap_or_default();
    let row: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2")
        .bind(org_id)
        .bind(name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| RegistryCredentialsError::Internal(error_response(Error::Other(e.to_string()))))?;
    let Some((secret_id,)) = row else {
        return Err(RegistryCredentialsError::Unusable(format!("secret {name} does not exist in this organization")));
    };
    let value = state.secret_store.resolve(SecretId::new(secret_id)).await.map_err(|_| RegistryCredentialsError::Unusable(format!("secret {name} could not be read from the SecretStore")))?;
    let text = String::from_utf8(value.as_bytes().to_vec()).map_err(|_| RegistryCredentialsError::Unusable(format!("secret {name} is not text")))?;
    match text.split_once(':') {
        Some((username, password)) if !username.is_empty() => Ok(Some(crate::oci_registry::Credentials { username: username.to_owned(), password: password.to_owned() })),
        _ => Err(RegistryCredentialsError::Unusable(format!("secret {name} must hold username:password"))),
    }
}

/// [`registry_credentials_core`] for the routes that verify and search: an unusable secret is a 422 naming the registry.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn registry_credentials(state: &AppState, org_id: Uuid, registry_slug: &str, registry: &Value) -> Result<Option<crate::oci_registry::Credentials>, Response> {
    registry_credentials_core(state, org_id, registry).await.map_err(|failure| match failure {
        RegistryCredentialsError::Unusable(why) => (StatusCode::UNPROCESSABLE_ENTITY, format!("registry {registry_slug}: {why}")).into_response(),
        RegistryCredentialsError::Internal(response) => response,
    })
}

#[derive(Serialize)]
pub struct RegistryPullCredential {
    pub registry_host: String,
    pub username: String,
    pub password: String,
}

/// REQ-ARI-008: the pull credentials of the registry of the image the run's profile runs, issued to the controller for one live run so that
/// the Job can pull with them. Like the model key: only an administrator of the organization (the controller), only for a run of a repository
/// of that organization that has not ended, and only for the registry of the image of THE RUN'S profile (as pinned when the run was created) --
/// the request names nothing, so no other registry can be asked for. `204` for a registry without credentials. Every issue is audited with the
/// run and never with the value.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn registry_pull_credential(State(state): State<AppState>, headers: HeaderMap, Path((repo_id, run_id)): Path<(Uuid, Uuid)>) -> Result<Response, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let run = state.agent_runs.get(run_id).await.map_err(error_response)?;
    if run.repo_id.as_uuid() != repo_id {
        return Err(error_response(Error::NotFound(format!("agent run {run_id}"))));
    }
    if !matches!(run.status, metadata::AgentRunStatus::Created | metadata::AgentRunStatus::Running) {
        return Err(error_response(Error::Conflict("the run is not live: a credential is issued only to a run that has not ended".into())));
    }
    let (Some(profile_slug), Some(profile_version)) = (run.profile_id.clone(), run.profile_version) else {
        return Err(error_response(Error::Forbidden("the run has no profile, so no image".into())));
    };
    let org: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(repo_id).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
    let Some((Some(org_id),)) = org else {
        return Err(error_response(Error::Forbidden("the run repository has no organization".into())));
    };
    let profiles = state.model_catalog.list(Some(org_id), Some(CatalogKind::Profile)).await.map_err(error_response)?;
    let current = profiles.iter().find(|p| p.slug == profile_slug).filter(|p| p.body["ready"] == true)
        .ok_or_else(|| error_response(Error::Conflict("the run's profile was revoked or is not ready".into())))?;
    let claims = require_admin(&state, claims, org_id, Some(current)).await?;
    let pinned = state.model_catalog.get_version(current.id, profile_version).await.map_err(error_response)?;
    let image_slug = pinned.body["image"].as_str().filter(|slug| !slug.is_empty())
        .ok_or_else(|| error_response(Error::Conflict("the run's profile names no image of the catalog".into())))?;
    let images = state.model_catalog.list(Some(org_id), Some(CatalogKind::Image)).await.map_err(error_response)?;
    let image = images.iter().find(|image| image.slug == image_slug).filter(|image| image.body["deleted"] != true)
        .ok_or_else(|| error_response(Error::Conflict("the run's image is no longer in the catalog".into())))?;
    let registries = state.model_catalog.list(Some(org_id), Some(CatalogKind::Registry)).await.map_err(error_response)?;
    let registry_slug = image.body["registry"].as_str().unwrap_or_default();
    let registry = registries.iter().find(|registry| registry.slug == registry_slug && registry.body["deleted"] != true)
        .ok_or_else(|| error_response(Error::Conflict("the registry of the run's image is no longer in the catalog".into())))?;
    let credentials = match registry_credentials_core(&state, org_id, &registry.body).await {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return Ok(StatusCode::NO_CONTENT.into_response()),
        Err(RegistryCredentialsError::Unusable(why)) => return Err(error_response(Error::Conflict(format!("registry {registry_slug}: {why}")))),
        Err(RegistryCredentialsError::Internal(response)) => return Err(response),
    };
    let reference = image.body["reference"].as_str().unwrap_or_default();
    let registry_host = metadata::model_catalog::reference_host(reference).ok_or_else(|| error_response(Error::Conflict("the image reference has no host".into())))?;
    let secret_name = registry.body["secret_ref"]["name"].as_str().unwrap_or_default().to_owned();
    let event = events::ModelCatalogChanged {
        org_id: org_id.to_string(), entity_id: Some(registry.id.to_string()),
        kind: Some("secret".to_owned()), slug: Some(secret_name), version: None,
        action: "registry_secret_resolved".to_owned(), actor: claims.subject.clone(),
        occurred_at: chrono::Utc::now().to_rfc3339(), run_id: Some(run_id.to_string()),
    };
    let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
    outbox::record_event(&state.db_pool, org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &format!("resolve:{run_id}:{}", Uuid::new_v4()), &payload)
        .await.map_err(|e| error_response(Error::Other(format!("could not record the resolution: {e}"))))?;
    let mut response = Json(RegistryPullCredential { registry_host, username: credentials.username, password: credentials.password }).into_response();
    response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Asks the image's registry whether the manifest at the image's digest exists, and returns the body with `verified_at` and
/// `verified_digest` set by the server (a person cannot type them). The registry's address, state and host are checked before
/// the network is touched; the answer of the registry decides the rest. Nothing is saved here.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub(crate) async fn verified_image_body(state: &AppState, org_id: Uuid, body: &Value, previous: Option<&Value>) -> Result<Value, Response> {
    let slug = body.get("registry").and_then(Value::as_str).unwrap_or_default();
    let registries = state.model_catalog.list(Some(org_id), Some(CatalogKind::Registry)).await.map_err(error_response)?;
    let registry = registries.iter().find(|entity| entity.slug == slug).ok_or_else(|| error_response(Error::InvalidInput(format!("registry {slug} does not exist in this organization"))))?;
    let kept = previous.is_some_and(|previous| previous.get("reference") == body.get("reference") && previous.get("registry") == body.get("registry"));
    metadata::model_catalog::check_image_against_registry(body, slug, &registry.body, !kept).map_err(error_response)?;
    let reference = body.get("reference").and_then(Value::as_str).unwrap_or_default();
    let parsed = crate::oci_registry::parse_reference(reference).ok_or_else(|| error_response(Error::InvalidInput(format!("image reference {reference:?} is not <host>/<repository>@sha256:<digest>"))))?;
    let credentials = registry_credentials(state, org_id, slug, &registry.body).await?;
    let login = crate::oci_registry::TokenLogin::from_registry_body(&registry.body);
    let access = crate::oci_registry::Access { credentials: credentials.as_ref(), login: login.as_ref() };
    let base_url = registry.body.get("url").and_then(Value::as_str).unwrap_or_default();
    let held = crate::oci_registry::head_manifest(&crate::oci_registry::client(), base_url, &parsed.repository, &parsed.digest, access)
        .await
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response())?;
    let mut verified = body.clone();
    if let Some(object) = verified.as_object_mut() {
        object.insert("verified_at".to_owned(), Value::String(chrono::Utc::now().to_rfc3339()));
        object.insert("verified_digest".to_owned(), Value::String(held));
    }
    Ok(verified)
}

/// `POST /model-catalog/{id}/verify-image` -- the "Check" button: asks the registry again about a registered image and, when it
/// answers, records the time as a new version. `Admin` on the organization. A registry that no longer has the manifest is a 422 with
/// the reason, and the image is left as it was.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn verify_image_route(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<EntityResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let current = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, current.org_id, Some(&current)).await?;
    if current.kind != CatalogKind::Image {
        return Err(error_response(Error::NotFound("image not found".into())));
    }
    let verified = verified_image_body(&state, current.org_id, &current.body, Some(&current.body)).await?;
    let entity = state.model_catalog.new_version(id, current.version, &verified, &claims.subject).await.map_err(error_response)?;
    record(&state, entity.org_id, Some(&entity), "image_verified", &claims.subject).await;
    Ok(Json(entity.into()))
}

// ---- finding images in a registry and registering one by choice (REQ-ARI-007) ----

#[derive(Debug, Deserialize)]
pub struct DiscoverQuery {
    /// Fewer repositories than the platform's own limit, never more.
    #[serde(default)]
    pub max_repositories: Option<usize>,
    #[serde(default)]
    pub max_tags: Option<usize>,
}

/// The most repository names read from a catalog before the filters are applied: a registry with more than this is searched in its first part
/// and says so.
const CATALOG_SCAN_LIMIT: usize = 5000;

/// `GET /model-catalog/{id}/discover` -- a LIVE search in the registry with the filters the registry carries: repository patterns (or exact names
/// when the registry has no catalog API), a regular expression for the tags. Nothing is stored. The answer is bounded (repositories and tags
/// per repository) and says when it was cut. `Admin` on the organization, like the page that registers images.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn discover_images(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<DiscoverQuery>) -> Result<Json<Value>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let registry = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, registry.org_id, Some(&registry)).await?;
    if registry.kind != CatalogKind::Registry {
        return Err(error_response(Error::NotFound("registry not found".into())));
    }
    let body = &registry.body;
    let base_url = body.get("url").and_then(Value::as_str).unwrap_or_default();
    let credentials = registry_credentials(&state, registry.org_id, &registry.slug, body).await?;
    let login = crate::oci_registry::TokenLogin::from_registry_body(body);
    let access = crate::oci_registry::Access { credentials: credentials.as_ref(), login: login.as_ref() };
    let discovery = body.get("discovery").cloned().unwrap_or(Value::Null);
    let patterns: Vec<String> = discovery.get("repositories").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let use_catalog = discovery.get("use_catalog_api").and_then(Value::as_bool).unwrap_or(true);
    let tag_filter = match discovery.get("tag_pattern").and_then(Value::as_str).filter(|pattern| !pattern.is_empty()) {
        Some(pattern) => Some(regex::Regex::new(pattern).map_err(|e| error_response(Error::InvalidInput(format!("discovery.tag_pattern is not a regular expression: {e}"))))?),
        None => None,
    };
    let limits = crate::oci_registry::SearchLimits::capped(query.max_repositories, query.max_tags);
    let client = crate::oci_registry::client();
    let unprocessable = |e: crate::oci_registry::RegistryError| (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response();

    let mut truncated = false;
    let (source, mut names) = if use_catalog {
        let (scanned, scan_cut) = crate::oci_registry::list_repositories(&client, base_url, access, CATALOG_SCAN_LIMIT).await.map_err(unprocessable)?;
        truncated |= scan_cut;
        let wanted: Vec<String> = scanned.into_iter().filter(|name| patterns.is_empty() || patterns.iter().any(|pattern| crate::oci_registry::repository_matches(pattern, name))).collect();
        ("catalog", wanted)
    } else {
        // No catalog to ask: the names are the registry's own list, exact.
        ("names", patterns.clone())
    };
    names.sort();
    names.dedup();
    if names.len() > limits.max_repositories {
        names.truncate(limits.max_repositories);
        truncated = true;
    }
    let mut repositories = Vec::new();
    for name in names {
        match crate::oci_registry::list_tags(&client, base_url, &name, access, limits.max_tags_per_repository).await {
            Ok((tags, tags_cut)) => {
                let tags: Vec<String> = tags.into_iter().filter(|tag| tag_filter.as_ref().is_none_or(|filter| filter.is_match(tag))).collect();
                truncated |= tags_cut;
                if !tags.is_empty() {
                    repositories.push(serde_json::json!({"name": name, "tags": tags, "tags_truncated": tags_cut}));
                }
            }
            // One repository that cannot be read (it was removed since the catalog was read, or is not there at all) does not hide the others.
            Err(error) => repositories.push(serde_json::json!({"name": name, "tags": [], "tags_truncated": false, "error": error.to_string()})),
        }
    }
    Ok(Json(serde_json::json!({
        "registry": registry.slug, "source": source, "repositories": repositories, "truncated": truncated,
        "limits": {"max_repositories": limits.max_repositories, "max_tags": limits.max_tags_per_repository},
    })))
}

#[derive(Debug, Deserialize)]
pub struct RegisterImageRequest {
    pub registry: String,
    pub repository: String,
    pub tag: String,
    pub slug: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub stack_tags: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub roles: Vec<String>,
}

/// `POST /orgs/{id}/agent-images/register` -- registers the image a person chose from a search (REQ-ARI-007): the SERVER asks the registry which
/// digest the tag points at now and registers THAT digest; the tag is kept as `source_tag` for information only. Nothing keeps the tag
/// afterwards, so moving it in the registry does not change what a profile runs. `Admin` on the organization.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn register_image(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Json(request): Json<RegisterImageRequest>) -> Result<(StatusCode, Json<EntityResponse>), Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    let registries = state.model_catalog.list(Some(org_id), Some(CatalogKind::Registry)).await.map_err(error_response)?;
    let registry = registries.iter().find(|entity| entity.slug == request.registry)
        .ok_or_else(|| error_response(Error::InvalidInput(format!("registry {} does not exist in this organization", request.registry))))?;
    let base_url = registry.body.get("url").and_then(Value::as_str).unwrap_or_default();
    let host = metadata::model_catalog::registry_host(base_url).map_err(error_response)?;
    let credentials = registry_credentials(&state, org_id, &registry.slug, &registry.body).await?;
    let login = crate::oci_registry::TokenLogin::from_registry_body(&registry.body);
    let access = crate::oci_registry::Access { credentials: credentials.as_ref(), login: login.as_ref() };
    let digest = crate::oci_registry::head_manifest(&crate::oci_registry::client(), base_url, &request.repository, &request.tag, access)
        .await
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response())?;
    let body = serde_json::json!({
        "display_name": request.display_name, "description": request.description, "registry": request.registry,
        "reference": format!("{host}/{}@{digest}", request.repository), "source_tag": request.tag,
        "stack_tags": request.stack_tags, "tags": request.tags, "roles": request.roles,
    });
    // From here it is the same road as an image typed by hand with its digest: the registry is asked about the digest, the shape and the
    // dictionary are checked, and the entity is written.
    let verified = verified_image_body(&state, org_id, &body, None).await?;
    let entity = state.model_catalog.create(org_id, CatalogKind::Image, &request.slug, &verified, &claims.subject).await.map_err(error_response)?;
    record(&state, org_id, Some(&entity), "created", &claims.subject).await;
    Ok((StatusCode::CREATED, Json(entity.into())))
}

// ---- verification before enabling (REQ-MPA-005) -----------------------------

/// What the probe depends on. Enabling or disabling does not change it; editing
/// the model, the compatibility profile, or the provider's URL or key does.
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub(crate) fn verification_hash(deployment: &Value, provider: &Value) -> String {
    metadata::model_catalog::verification_hash(deployment, provider)
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn provider_body(state: &AppState, org_id: Uuid, deployment: &Value) -> Result<Value, Response> {
    let slug = deployment["provider"].as_str().unwrap_or_default();
    let providers = state.model_catalog.list(Some(org_id), Some(CatalogKind::Provider)).await.map_err(error_response)?;
    providers
        .into_iter()
        .find(|p| p.slug == slug)
        .map(|p| p.body)
        .ok_or_else(|| error_response(Error::InvalidInput(format!("provider {slug} does not exist in this organization"))))
}

pub(crate) enum Gate {
    /// Nothing to check: not an enabled deployment, or the check already stands.
    Open,
    /// The administrator chose to enable without a passing check.
    Override(String),
}

/// A deployment may be enabled only when its current configuration has passed
/// verification, or an administrator has recorded a decision to accept it.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub(crate) async fn verification_gate(state: &AppState, org_id: Uuid, kind: CatalogKind, previous: Option<&CatalogEntity>, body: &Value, accept: bool) -> Result<Gate, Response> {
    if kind != CatalogKind::Deployment || body["enabled"].as_bool() != Some(true) {
        return Ok(Gate::Open);
    }
    let provider = provider_body(state, org_id, body).await?;
    let hash = verification_hash(body, &provider);
    // Already enabled and the verified configuration did not change.
    if let Some(prev) = previous
        && prev.body["enabled"].as_bool() == Some(true) {
            let prev_provider = provider_body(state, org_id, &prev.body).await?;
            if verification_hash(&prev.body, &prev_provider) == hash {
                return Ok(Gate::Open);
            }
        }
    if let Some(prev) = previous {
        let standing: Option<(bool, Option<String>, bool)> = sqlx::query_as("SELECT ok, accepted_by, usage_confirmed FROM catalog_verification WHERE entity_id = $1 AND config_hash = $2")
            .bind(prev.id)
            .bind(&hash)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| error_response(Error::Other(e.to_string())))?;
        if let Some((ok, accepted_by, usage_confirmed)) = standing {
            let requires_usage = body.get("token_limit").and_then(Value::as_i64).is_some();
            if (ok || accepted_by.is_some()) && (!requires_usage || usage_confirmed) {
                return Ok(Gate::Open);
            }
        }
    }
    if accept {
        if body.get("token_limit").and_then(Value::as_i64).is_some() {
            return Err(error_response(Error::InvalidInput("risk acceptance cannot enable a token quota until model verification confirms complete usage".into())));
        }
        return Ok(Gate::Override(hash));
    }
    Err(error_response(Error::InvalidInput(
        "a deployment is enabled only after its configuration has passed verification: verify it (POST /model-catalog/{id}/verify), or accept the risk explicitly".into(),
    )))
}

pub(crate) async fn accept_unverified(state: &AppState, entity: &CatalogEntity, hash: &str, actor: &str, reason: &str) {
    let result = sqlx::query(
        "INSERT INTO catalog_verification (entity_id, config_hash, ok, checks, checked_by, accepted_by, accepted_reason) VALUES ($1, $2, false, '[]'::jsonb, $3, $3, $4) \
         ON CONFLICT (entity_id, config_hash) DO UPDATE SET accepted_by = EXCLUDED.accepted_by, accepted_reason = EXCLUDED.accepted_reason",
    )
    .bind(entity.id)
    .bind(hash)
    .bind(actor)
    .bind(reason)
    .execute(&state.db_pool)
    .await;
    if let Err(error) = result {
        tracing::error!(%error, "failed to record an accepted unverified deployment");
    }
    record(state, entity.org_id, Some(entity), "verification_overridden", actor).await;
}

/// Why a diagnostic request was not sent (REQ-PLW-021): `token_budget`, `request_too_large` or `admission_failed`.
#[derive(Debug, Serialize)]
pub struct NotSent {
    pub code: &'static str,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct VerificationResponse {
    pub ok: bool,
    /// `false` when the budget refused the model request: nothing was stored and `ok` says nothing about the model.
    pub request_sent: bool,
    pub not_sent: Option<NotSent>,
    pub checks: Value,
    pub checked_at: chrono::DateTime<chrono::Utc>,
    pub checked_by: String,
    pub accepted_by: Option<String>,
    pub accepted_reason: Option<String>,
    pub usage_confirmed: bool,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub usage_warning: Option<String>,
    /// Set when the probe ran without the provider's key (it is held outside the platform).
    pub note: Option<String>,
}

/// The response limit a diagnostic request sends: the deployment's own `max_output_tokens`, or none at all (REQ-PLW-019).
/// A deployment that sets no limit gets none from the platform either, the same as its managed requests.
fn deployment_response_limit(body: &Value) -> Option<u32> {
    body.get("max_output_tokens").and_then(Value::as_u64).and_then(|value| u32::try_from(value).ok()).filter(|value| *value > 0)
}

const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Asks the real endpoint to do what an agent needs (list, stream, call a tool)
/// and stores the answer against the current configuration.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn verify(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<VerificationResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Err(error_response(Error::InvalidInput("only a deployment can be verified".into())));
    }
    let provider = provider_body(&state, entity.org_id, &entity.body).await?;
    let hash = verification_hash(&entity.body, &provider);

    let (api_key, note) = provider_key(&state, entity.org_id, &provider).await?;

    let max_output_tokens = deployment_response_limit(&entity.body);
    let budget = CatalogDiagnosticBudget {
        repository: state.agent_runs.clone(),
        deployment_id: entity.id,
        operation_id: Uuid::new_v4(),
        token_limit: entity.body.get("token_limit").and_then(Value::as_i64),
        window_seconds: entity.body.get("token_window_seconds").and_then(Value::as_i64),
    };
    let result = crate::model_verify::probe_with_budget(
        provider["base_url"].as_str().unwrap_or_default(),
        api_key.as_deref(),
        entity.body["model_id"].as_str().unwrap_or_default(),
        entity.body["compatibility_profile"].as_str().unwrap_or_default(),
        max_output_tokens,
        PROBE_TIMEOUT,
        Some(&budget),
    )
    .await;
    let checks = serde_json::to_value(&result.checks).map_err(|e| error_response(Error::Other(e.to_string())))?;
    // REQ-PLW-021: a request the budget refused never reached the model. It is not a result, so the standing verification of this
    // configuration stays as it is; the answer says the request was not sent and why.
    if let Some(refusal) = result.checks.iter().find(|check| !check.ok && crate::model_verify::NOT_SENT_CODES.contains(&check.name)) {
        record(&state, entity.org_id, Some(&entity), "verification_not_sent", &claims.subject).await;
        let reason = refusal.detail.clone();
        return Ok(Json(VerificationResponse { ok: false, request_sent: false, not_sent: Some(NotSent { code: refusal.name, reason }), checks, checked_at: chrono::Utc::now(), checked_by: claims.subject, accepted_by: None, accepted_reason: None, usage_confirmed: false, input_tokens: None, output_tokens: None, usage_warning: None, note }));
    }
    let row = sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, Option<String>, Option<String>)>(
        "INSERT INTO catalog_verification (entity_id, config_hash, ok, checks, checked_by, usage_confirmed, input_tokens, output_tokens) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (entity_id, config_hash) DO UPDATE SET ok = EXCLUDED.ok, checks = EXCLUDED.checks, checked_by = EXCLUDED.checked_by, usage_confirmed = EXCLUDED.usage_confirmed, input_tokens = EXCLUDED.input_tokens, output_tokens = EXCLUDED.output_tokens, checked_at = now() \
         RETURNING checked_at, accepted_by, accepted_reason",
    )
    .bind(entity.id)
    .bind(&hash)
    .bind(result.ok)
    .bind(&checks)
    .bind(&claims.subject)
    .bind(result.usage_confirmed)
    .bind(result.input_tokens)
    .bind(result.output_tokens)
    .fetch_one(&state.db_pool)
    .await
    .map_err(|e| error_response(Error::Other(e.to_string())))?;
    record(&state, entity.org_id, Some(&entity), if result.ok { "verified" } else { "verification_failed" }, &claims.subject).await;
    let usage_warning = if !result.usage_confirmed {
        Some("Проверка не подтвердила полный фактический input/output usage; такой deployment не сможет подтвердить расход этого запроса.".to_owned())
    } else if entity.body.get("token_limit").and_then(Value::as_i64).is_some() {
        Some("Режим квоты приблизительный: оценка input и поддержка output cap провайдером не подтверждены; размер перерасхода не гарантируется.".to_owned())
    } else { None };
    Ok(Json(VerificationResponse { ok: result.ok, request_sent: true, not_sent: None, checks, checked_at: row.0, checked_by: claims.subject, accepted_by: row.1, accepted_reason: row.2, usage_confirmed: result.usage_confirmed, input_tokens: result.input_tokens, output_tokens: result.output_tokens, usage_warning, note }))
}

/// The provider's key when the platform holds it, or why the probe ran without
/// one. A key held elsewhere cannot be read here.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn provider_key(state: &AppState, org_id: Uuid, provider: &Value) -> Result<(Option<String>, Option<String>), Response> {
    let secret = &provider["secret_ref"];
    if secret["store"].as_str() != Some("platform") {
        return Ok((None, Some("the key is held outside the platform, so the probe ran without it".to_owned())));
    }
    let name = secret["name"].as_str().unwrap_or_default();
    let row: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2")
        .bind(org_id)
        .bind(name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    Ok(match row {
        Some((secret_id,)) => match state.secret_store.resolve(SecretId::new(secret_id)).await {
            Ok(value) => (String::from_utf8(value.as_bytes().to_vec()).ok(), None),
            Err(_) => (None, Some("the key could not be read from the SecretStore; the probe ran without it".to_owned())),
        },
        None => (None, Some(format!("the key {name} does not exist; the probe ran without it"))),
    })
}

#[derive(Serialize)]
pub struct AdmissionResponse {
    pub role: &'static str,
    /// Result of the most recent probe; a temporary provider outage does not revoke a prior admission.
    pub status: &'static str,
    /// `false` when the model request of the latest attempt was never sent (`status` is `not_sent`): the attempt says nothing about the model.
    pub request_sent: bool,
    pub admitted: bool,
    pub problems: Value,
    /// How many valid proposals the deployment had to write in a row, and how many it wrote.
    pub required: u32,
    pub passed: u32,
    pub checked_at: chrono::DateTime<chrono::Utc>,
    pub checked_by: String,
    pub note: Option<String>,
    /// Present only in the immediate POST response; never stored in the
    /// admission row or returned by GET because it may contain model output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<crate::model_verify::ModelDiagnostic>,
}

#[derive(Debug, Default, Deserialize)]
pub struct VerifyProposeRequest {
    /// Valid proposals in a row a deployment must write to be admitted. Default 3, at most 5.
    #[serde(default)]
    pub attempts: Option<u32>,
}

const DEFAULT_ADMISSION_ATTEMPTS: u32 = 3;
const MAX_ADMISSION_ATTEMPTS: u32 = 5;

/// The administrator's notes for a deployment, from its own `skills.notes` or from the skill set it
/// names -- the same words the worker gives the model in a real run.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn deployment_notes(state: &AppState, deployment: &CatalogEntity) -> Result<Option<String>, Response> {
    let sets = state.model_catalog.list(Some(deployment.org_id), Some(CatalogKind::Skillset)).await.map_err(error_response)?;
    let by_slug: std::collections::BTreeMap<&str, &CatalogEntity> = sets.iter().map(|e| (e.slug.as_str(), e)).collect();
    let (profile, _missing) = crate::agent_catalog::resolve_skill_set(deployment.body.get("skills"), &by_slug);
    Ok(profile.and_then(|p| p.get("notes").and_then(Value::as_str).map(str::to_owned)))
}

/// Asks the model to write a proposal for a fixture conversation, through the
/// same platform check a real proposal meets, and admits the deployment to the
/// `propose` role only when that proposal is valid (REQ-AAP-008). The result is
/// stored against the current configuration hash, so editing the deployment
/// withdraws the admission.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn verify_propose(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, request: Option<Json<VerifyProposeRequest>>) -> Result<Json<AdmissionResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Err(error_response(Error::InvalidInput("only a deployment can be admitted to a role".into())));
    }
    let provider = provider_body(&state, entity.org_id, &entity.body).await?;
    let hash = verification_hash(&entity.body, &provider);
    let (api_key, note) = provider_key(&state, entity.org_id, &provider).await?;
    let notes = deployment_notes(&state, &entity).await?;
    let required = request.and_then(|Json(r)| r.attempts).unwrap_or(DEFAULT_ADMISSION_ATTEMPTS).clamp(1, MAX_ADMISSION_ATTEMPTS);
    let max_output_tokens = deployment_response_limit(&entity.body);
    let budget = CatalogDiagnosticBudget { repository: state.agent_runs.clone(), deployment_id: entity.id, operation_id: Uuid::new_v4(), token_limit: entity.body.get("token_limit").and_then(Value::as_i64), window_seconds: entity.body.get("token_window_seconds").and_then(Value::as_i64) };
    let result = crate::model_verify::probe_proposal_repeated_with_budget(
        provider["base_url"].as_str().unwrap_or_default(),
        api_key.as_deref(),
        entity.body["model_id"].as_str().unwrap_or_default(),
        entity.body["compatibility_profile"].as_str().unwrap_or_default(),
        notes.as_deref(),
        required,
        max_output_tokens,
        PROBE_TIMEOUT,
        Some(&budget),
    )
    .await;
    let status = if !result.ok && crate::model_verify::not_sent_problem(&result.problems).is_some() { "not_sent" } else if result.temporarily_unavailable { "temporarily_unavailable" } else if result.ok { "admitted" } else { "refused" };
    let diagnostic = result.diagnostic;
    let problems = Value::Array(result.problems);
    let (checked_at, admitted, required, passed): (chrono::DateTime<chrono::Utc>, bool, i32, i32) = sqlx::query_as(
        "INSERT INTO catalog_role_admission (entity_id, config_hash, role, ok, problems, checked_by, required, passed, status) VALUES ($1, $2, 'propose', $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (entity_id, config_hash, role) DO UPDATE SET \
           ok = CASE WHEN EXCLUDED.status IN ('temporarily_unavailable', 'not_sent') THEN catalog_role_admission.ok ELSE EXCLUDED.ok END, \
           problems = EXCLUDED.problems, checked_by = EXCLUDED.checked_by, \
           required = CASE WHEN EXCLUDED.status IN ('temporarily_unavailable', 'not_sent') THEN catalog_role_admission.required ELSE EXCLUDED.required END, \
           passed = CASE WHEN EXCLUDED.status IN ('temporarily_unavailable', 'not_sent') THEN catalog_role_admission.passed ELSE EXCLUDED.passed END, \
           status = EXCLUDED.status, checked_at = now() \
         RETURNING checked_at, ok, required, passed",
    )
    .bind(entity.id)
    .bind(&hash)
    .bind(result.ok)
    .bind(&problems)
    .bind(&claims.subject)
    .bind(result.required as i32)
    .bind(result.passed as i32)
    .bind(status)
    .fetch_one(&state.db_pool)
    .await
    .map_err(|e| error_response(Error::Other(e.to_string())))?;
    record(&state, entity.org_id, Some(&entity), match status { "admitted" => "admitted_propose", "temporarily_unavailable" => "admission_probe_unavailable_propose", "not_sent" => "admission_not_sent_propose", _ => "admission_refused_propose" }, &claims.subject).await;
    Ok(Json(AdmissionResponse { role: "propose", status, request_sent: status != "not_sent", admitted, problems, required: required as u32, passed: passed as u32, checked_at, checked_by: claims.subject, note, diagnostic }))
}

/// The standing admission of a deployment's current configuration, if any.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn propose_admission(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Option<AdmissionResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Ok(Json(None));
    }
    let provider = provider_body(&state, entity.org_id, &entity.body).await?;
    let hash = verification_hash(&entity.body, &provider);
    let row: Option<RoleAdmissionRow> =
        sqlx::query_as("SELECT ok, problems, checked_at, checked_by, required, passed, status FROM catalog_role_admission WHERE entity_id = $1 AND config_hash = $2 AND role = 'propose'")
            .bind(entity.id)
            .bind(&hash)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| error_response(Error::Other(e.to_string())))?;
    Ok(Json(row.map(|(ok, problems, checked_at, checked_by, required, passed, status)| AdmissionResponse { role: "propose", request_sent: status != "not_sent", status: match status.as_str() { "temporarily_unavailable" => "temporarily_unavailable", "not_sent" => "not_sent", "admitted" => "admitted", _ => "refused" }, admitted: ok, problems, required: required as u32, passed: passed as u32, checked_at, checked_by, note: None, diagnostic: None })))
}

/// Deployments (by entity id) admitted to `propose` for their current
/// configuration. `deployments` and `providers` are the catalog entities in scope.
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub(crate) async fn admitted_for_propose(state: &AppState, entities: &[CatalogEntity]) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT entity_id, config_hash FROM catalog_role_admission WHERE role = 'propose' AND ok").fetch_all(&state.db_pool).await?;
    let mut admitted = std::collections::HashSet::new();
    for deployment in entities.iter().filter(|e| e.kind == CatalogKind::Deployment) {
        let slug = deployment.body["provider"].as_str().unwrap_or_default();
        let Some(provider) = entities.iter().find(|p| p.kind == CatalogKind::Provider && p.org_id == deployment.org_id && p.slug == slug) else { continue };
        let hash = verification_hash(&deployment.body, &provider.body);
        if rows.iter().any(|(id, h)| *id == deployment.id && *h == hash) {
            admitted.insert(deployment.id);
        }
    }
    Ok(admitted)
}

/// Admits a deployment to the `coding` role the same way `verify_propose`
/// admits one to `propose` (agent-coding-iteration REQ-ACI-024): the model is
/// asked to make one valid `workspace__edit_file` call on a fixture file,
/// repeatedly, through the same platform check a real edit is held to
/// (`hold_to_the_coding_fixture`, REQ-ACI-012's unambiguity contract). The run
/// `1c237fa8` that prompted this requirement made zero edit calls and still
/// reported completion; this fixture would have refused it before dispatch.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn verify_coding(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, request: Option<Json<VerifyProposeRequest>>) -> Result<Json<AdmissionResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Err(error_response(Error::InvalidInput("only a deployment can be admitted to a role".into())));
    }
    let provider = provider_body(&state, entity.org_id, &entity.body).await?;
    let hash = verification_hash(&entity.body, &provider);
    let (api_key, note) = provider_key(&state, entity.org_id, &provider).await?;
    let required = request.and_then(|Json(r)| r.attempts).unwrap_or(DEFAULT_ADMISSION_ATTEMPTS).clamp(1, MAX_ADMISSION_ATTEMPTS);
    let max_output_tokens = deployment_response_limit(&entity.body);
    let budget = CatalogDiagnosticBudget { repository: state.agent_runs.clone(), deployment_id: entity.id, operation_id: Uuid::new_v4(), token_limit: entity.body.get("token_limit").and_then(Value::as_i64), window_seconds: entity.body.get("token_window_seconds").and_then(Value::as_i64) };
    let result = crate::model_verify::probe_coding_repeated_with_budget(
        provider["base_url"].as_str().unwrap_or_default(),
        api_key.as_deref(),
        entity.body["model_id"].as_str().unwrap_or_default(),
        entity.body["compatibility_profile"].as_str().unwrap_or_default(),
        required,
        max_output_tokens,
        PROBE_TIMEOUT,
        Some(&budget),
    )
    .await;
    let status = if !result.ok && crate::model_verify::not_sent_problem(&result.problems).is_some() { "not_sent" } else if result.temporarily_unavailable { "temporarily_unavailable" } else if result.ok { "admitted" } else { "refused" };
    let diagnostic = result.diagnostic;
    let problems = Value::Array(result.problems);
    let (checked_at, admitted, required, passed): (chrono::DateTime<chrono::Utc>, bool, i32, i32) = sqlx::query_as(
        "INSERT INTO catalog_role_admission (entity_id, config_hash, role, ok, problems, checked_by, required, passed, status) VALUES ($1, $2, 'coding', $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (entity_id, config_hash, role) DO UPDATE SET \
           ok = CASE WHEN EXCLUDED.status IN ('temporarily_unavailable', 'not_sent') THEN catalog_role_admission.ok ELSE EXCLUDED.ok END, \
           problems = EXCLUDED.problems, checked_by = EXCLUDED.checked_by, \
           required = CASE WHEN EXCLUDED.status IN ('temporarily_unavailable', 'not_sent') THEN catalog_role_admission.required ELSE EXCLUDED.required END, \
           passed = CASE WHEN EXCLUDED.status IN ('temporarily_unavailable', 'not_sent') THEN catalog_role_admission.passed ELSE EXCLUDED.passed END, \
           status = EXCLUDED.status, checked_at = now() \
         RETURNING checked_at, ok, required, passed",
    )
    .bind(entity.id)
    .bind(&hash)
    .bind(result.ok)
    .bind(&problems)
    .bind(&claims.subject)
    .bind(result.required as i32)
    .bind(result.passed as i32)
    .bind(status)
    .fetch_one(&state.db_pool)
    .await
    .map_err(|e| error_response(Error::Other(e.to_string())))?;
    record(&state, entity.org_id, Some(&entity), match status { "admitted" => "admitted_coding", "temporarily_unavailable" => "admission_probe_unavailable_coding", "not_sent" => "admission_not_sent_coding", _ => "admission_refused_coding" }, &claims.subject).await;
    Ok(Json(AdmissionResponse { role: "coding", status, request_sent: status != "not_sent", admitted, problems, required: required as u32, passed: passed as u32, checked_at, checked_by: claims.subject, note, diagnostic }))
}

/// The standing admission of a deployment's current configuration to `coding`, if any.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn coding_admission(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Option<AdmissionResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Ok(Json(None));
    }
    let provider = provider_body(&state, entity.org_id, &entity.body).await?;
    let hash = verification_hash(&entity.body, &provider);
    let row: Option<RoleAdmissionRow> =
        sqlx::query_as("SELECT ok, problems, checked_at, checked_by, required, passed, status FROM catalog_role_admission WHERE entity_id = $1 AND config_hash = $2 AND role = 'coding'")
            .bind(entity.id)
            .bind(&hash)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| error_response(Error::Other(e.to_string())))?;
    Ok(Json(row.map(|(ok, problems, checked_at, checked_by, required, passed, status)| AdmissionResponse { role: "coding", request_sent: status != "not_sent", status: match status.as_str() { "temporarily_unavailable" => "temporarily_unavailable", "not_sent" => "not_sent", "admitted" => "admitted", _ => "refused" }, admitted: ok, problems, required: required as u32, passed: passed as u32, checked_at, checked_by, note: None, diagnostic: None })))
}

/// Deployments (by entity id) admitted to `coding` for their current
/// configuration -- the same shape as [`admitted_for_propose`].
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub(crate) async fn admitted_for_coding(state: &AppState, entities: &[CatalogEntity]) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT entity_id, config_hash FROM catalog_role_admission WHERE role = 'coding' AND ok").fetch_all(&state.db_pool).await?;
    let mut admitted = std::collections::HashSet::new();
    for deployment in entities.iter().filter(|e| e.kind == CatalogKind::Deployment) {
        let slug = deployment.body["provider"].as_str().unwrap_or_default();
        let Some(provider) = entities.iter().find(|p| p.kind == CatalogKind::Provider && p.org_id == deployment.org_id && p.slug == slug) else { continue };
        let hash = verification_hash(&deployment.body, &provider.body);
        if rows.iter().any(|(id, h)| *id == deployment.id && *h == hash) {
            admitted.insert(deployment.id);
        }
    }
    Ok(admitted)
}

/// Deployments whose current provider/model configuration has passed its
/// readiness probe, or has an explicit administrator acceptance. A verification
/// for an older configuration hash never makes the current deployment ready.
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub(crate) async fn ready_deployments(state: &AppState, entities: &[CatalogEntity]) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    metadata::agent_catalog::ready_deployments(&state.db_pool, entities)
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

/// The standing verification of a deployment's current configuration, if any.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn verification(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Option<VerificationResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Ok(Json(None));
    }
    let provider = provider_body(&state, entity.org_id, &entity.body).await?;
    let hash = verification_hash(&entity.body, &provider);
    let row: Option<ProbeVerificationRow> = sqlx::query_as(
        "SELECT ok, checks, checked_at, checked_by, accepted_by, accepted_reason, usage_confirmed, input_tokens, output_tokens FROM catalog_verification WHERE entity_id = $1 AND config_hash = $2",
    )
    .bind(entity.id)
    .bind(&hash)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|e| error_response(Error::Other(e.to_string())))?;
    Ok(Json(row.map(|(ok, checks, checked_at, checked_by, accepted_by, accepted_reason, usage_confirmed, input_tokens, output_tokens)| VerificationResponse { ok, request_sent: true, not_sent: None, checks, checked_at, checked_by, accepted_by, accepted_reason, usage_confirmed, input_tokens, output_tokens, usage_warning: (!usage_confirmed).then(|| "Проверка не подтвердила полный usage модели.".to_owned()), note: None })))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub(crate) async fn provider_body_for_import(state: &AppState, entity: &CatalogEntity) -> Result<Value, Response> {
    provider_body(state, entity.org_id, &entity.body).await
}

pub(crate) fn hash_for(deployment: &Value, provider: &Value) -> String {
    verification_hash(deployment, provider)
}

// ---- who may use a profile (REQ-MPA-006) ------------------------------------

fn assignment_slug(body: &Value) -> String {
    let scope = &body["scope"];
    let kind = scope["kind"].as_str().unwrap_or("scope");
    let id = scope["id"].as_str().unwrap_or_default();
    let raw = format!("{}-v{}-{}-{}-{}", body["profile_id"].as_str().unwrap_or("profile"), body["profile_version"], body["effect"].as_str().unwrap_or("allow"), kind, id.chars().take(8).collect::<String>());
    let mut out = String::new();
    for c in raw.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(63).collect::<String>().trim_end_matches('-').to_owned()
}

/// An assignment reaches only what its organization owns: itself, or one of its
/// repositories; and it names the profile's current version, so it cannot
/// silently point at a version that has been replaced.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn check_assignment(state: &AppState, org_id: Uuid, kind: CatalogKind, body: &Value) -> Result<(), Response> {
    if kind != CatalogKind::Assignment {
        return Ok(());
    }
    let scope = &body["scope"];
    let scope_id = scope["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()).unwrap_or_default();
    match scope["kind"].as_str() {
        Some("organization") if scope_id != org_id => {
            return Err(error_response(Error::InvalidInput("an assignment can name only its own organization".into())));
        }
        Some("subtree") => {
            let belongs: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM organization scope JOIN organization owner ON owner.id = $1 WHERE scope.id = $2 AND scope.path <@ owner.path)",
            )
            .bind(org_id)
            .bind(scope_id)
            .fetch_one(&state.db_pool)
            .await
            .map_err(|e| error_response(Error::Other(e.to_string())))?;
            if !belongs {
                return Err(error_response(Error::InvalidInput("the subtree must be this organization or one of its descendants".into())));
            }
        }
        Some("repository") => {
            let owner: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1")
                .bind(scope_id)
                .fetch_optional(&state.db_pool)
                .await
                .map_err(|e| error_response(Error::Other(e.to_string())))?;
            if owner.and_then(|o| o.0) != Some(org_id) {
                return Err(error_response(Error::InvalidInput("the repository does not belong to this organization".into())));
            }
        }
        _ => {}
    }
    let profile_id = body["profile_id"].as_str().unwrap_or_default();
    let profiles = state.model_catalog.list(Some(org_id), Some(CatalogKind::Profile)).await.map_err(error_response)?;
    let Some(profile) = profiles.iter().find(|p| p.slug == profile_id) else {
        return Err(error_response(Error::InvalidInput(format!("profile {profile_id} does not exist in this organization"))));
    };
    if body["profile_version"].as_i64() != Some(i64::from(profile.version)) {
        return Err(error_response(Error::InvalidInput(format!("profile {profile_id} is at version {}; an assignment names its current version", profile.version))));
    }
    Ok(())
}

// ---- the key of a deployment, for one run (REQ-MPA-003, REQ-APA-006) --------

#[derive(Debug, Deserialize)]
pub struct ModelCredentialRequest {
    pub deployment_id: String,
    pub deployment_version: i32,
    /// REQ-ACI-016: `advisor` asks for the key of the run's profile's advisor deployment instead of the
    /// run's own deployment. Absent: the run's own key.
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Serialize)]
pub struct ModelCredentialResponse {
    pub name: String,
    pub version: i32,
    pub value: String,
}

/// The one place the plaintext of a provider key leaves the SecretStore: to the
/// controller, for one live run, so it can hand it to that run's Job as a
/// Secret that lives only as long as the run. Refused unless the caller
/// administers the deployment's organization, the repository belongs to that
/// organization, the run belongs to the repository and has not ended, and the
/// deployment's key is one the platform holds. Every resolution is audited with
/// the run, never with the value.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn model_credential(State(state): State<AppState>, headers: HeaderMap, Path((repo_id, run_id)): Path<(Uuid, Uuid)>, Json(request): Json<ModelCredentialRequest>) -> Result<Response, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    match request.role.as_deref() {
        None => {}
        Some("advisor") => return advisor_credential(state, claims, repo_id, run_id, request).await,
        Some(_) => return Err(error_response(Error::InvalidInput("role must be advisor when given".into()))),
    }
    let run: Option<ModelCredentialRunRow> = sqlx::query_as(
        "SELECT repo_id, status, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, profile_id, profile_version FROM agent_run WHERE id = $1"
    ).bind(run_id).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
    match run {
        Some((run_repo, status, Some(deployment_slug), deployment_entity_id, Some(deployment_version), Some(store), Some(name), secret_version, Some(profile_id), Some(profile_version)))
            if run_repo == repo_id && matches!(status.as_str(), "created" | "running") => {
                if deployment_version != request.deployment_version || store != "platform" {
                    return Err(error_response(Error::Forbidden("the requested credential is not bound to this run".into())));
                }
                let repo_org: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(repo_id).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
                let Some((Some(org_id),)) = repo_org else {
                    return Err(error_response(Error::Forbidden("the run repository has no model deployment organization".into())));
                };
                let deployments = state.model_catalog.list(Some(org_id), Some(CatalogKind::Deployment)).await.map_err(error_response)?;
                let current_deployment = deployments.into_iter().find(|d| {
                    deployment_entity_id.map_or(d.slug == deployment_slug, |id| d.id == id)
                }).ok_or_else(|| error_response(Error::Conflict("the run's deployment is no longer available".into())))?;
                let requested_entity_id = Uuid::parse_str(&request.deployment_id).ok();
                if requested_entity_id.map_or(request.deployment_id != current_deployment.slug, |id| id != current_deployment.id) {
                    return Err(error_response(Error::Forbidden("the requested credential is not bound to this run".into())));
                }
                let deployment = state.model_catalog.get_version(current_deployment.id, deployment_version).await.map_err(error_response)?;
                let claims = require_admin(&state, claims, deployment.org_id, Some(&deployment)).await?;
                let repo_org: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(repo_id).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
                if repo_org.and_then(|r| r.0) != Some(deployment.org_id) {
                    return Err(error_response(Error::Forbidden("the repository does not belong to the deployment's organization".into())));
                }
                if deployment.body["enabled"] != true {
                    return Err(error_response(Error::Conflict("the run's deployment is disabled".into())));
                }
                // model-deployment-token-budget task 2.4, decision 1 (design.md): while the deployment's
                // quota is on, the key goes only to a run that already holds a live admitted reservation
                // on this deployment -- a worker built before admission (2.1/2.2) never calls the admit
                // route, so it never has one, and this is what stops it from reaching the provider.
                if deployment.body.get("token_limit").and_then(Value::as_i64).is_some() {
                    let admitted: Option<(Uuid,)> = sqlx::query_as(
                        "SELECT id FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND agent_run_id = $2 AND request_state = 'reserved' LIMIT 1",
                    ).bind(deployment.id).bind(run_id).fetch_optional(&state.db_pool).await
                        .map_err(|e| error_response(Error::Other(e.to_string())))?;
                    if admitted.is_none() {
                        return Err(error_response(Error::Forbidden("the run has no live admitted model request on this deployment's token budget".into())));
                    }
                }
                let profiles = state.model_catalog.list(Some(deployment.org_id), Some(CatalogKind::Profile)).await.map_err(error_response)?;
                let profile = profiles.iter().find(|p| p.slug == profile_id && p.version == profile_version)
                    .filter(|p| p.body["ready"] == true)
                    .ok_or_else(|| error_response(Error::Conflict("the run's profile was revoked or changed".into())))?;
                // A runtime names its profile by slug and follows its current version, as the agent
                // catalog serves it (`agent_catalog::build_catalog`); the version stored when the
                // runtime was written is not a revocation of later profile versions (live stand
                // 2026-09-30: every run of an edited profile was refused its key). The profile check
                // above already pins the run to a current, ready version.
                let runtimes = state.model_catalog.list(Some(deployment.org_id), Some(CatalogKind::Runtime)).await.map_err(error_response)?;
                if !runtimes.iter().any(|runtime| {
                    runtime.body["enabled"] == true
                        && runtime.body["profile_id"] == profile.slug
                        && runtime.body["deployment"] == deployment.slug
                }) {
                    return Err(error_response(Error::Conflict("the run's profile/deployment runtime was revoked".into())));
                }
                let provider_slug = deployment.body["provider"].as_str().unwrap_or_default();
                let providers = state.model_catalog.list(Some(deployment.org_id), Some(CatalogKind::Provider)).await.map_err(error_response)?;
                let provider = providers.iter().find(|provider| provider.slug == provider_slug)
                    .filter(|provider| provider.body["enabled"] == true)
                    .ok_or_else(|| error_response(Error::Conflict("the run's model provider was revoked or disabled".into())))?;
                let provider = &provider.body;
                let secret_ref = &provider["secret_ref"];
                if secret_ref["store"].as_str() != Some("platform")
                    || secret_ref["name"].as_str() != Some(name.as_str())
                    || secret_ref["version"].as_i64() != secret_version.map(i64::from) {
                    return Err(error_response(Error::Conflict("the run's model credential reference was revoked or rotated".into())));
                }
                let version = secret_version.ok_or_else(|| error_response(Error::Conflict("the run has no pinned SecretStore version".into())))?;
                let row: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3")
                    .bind(deployment.org_id).bind(&name).bind(version).fetch_optional(&state.db_pool).await
                    .map_err(|e| error_response(Error::Other(e.to_string())))?;
                let Some((secret_id,)) = row else { return Err(error_response(Error::Conflict("the run's model credential was revoked or rotated".into()))); };
                let value = state.secret_store.resolve(SecretId::new(secret_id)).await.map_err(error_response)?;
                let value = String::from_utf8(value.as_bytes().to_vec()).map_err(|_| error_response(Error::Other("the stored key is not text".into())))?;
                let event = events::ModelCatalogChanged {
                    org_id: deployment.org_id.to_string(), entity_id: Some(deployment.id.to_string()),
                    kind: Some("secret".to_owned()), slug: Some(name.clone()), version: Some(version),
                    action: "secret_resolved".to_owned(), actor: claims.subject.clone(),
                    occurred_at: chrono::Utc::now().to_rfc3339(), run_id: Some(run_id.to_string()),
                };
                let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
                outbox::record_event(&state.db_pool, deployment.org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &format!("resolve:{run_id}:{}", Uuid::new_v4()), &payload)
                    .await.map_err(|e| error_response(Error::Other(format!("could not record the resolution: {e}"))))?;
                let mut response = Json(ModelCredentialResponse { name, version, value }).into_response();
                response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
                Ok(response)
            }
        Some((run_repo, ..)) if run_repo != repo_id => Err(error_response(Error::NotFound(format!("agent run {run_id}")))),
        Some((_, status, ..)) if !matches!(status.as_str(), "created" | "running") => Err(error_response(Error::Conflict("the run is not live: a credential is issued only to a run that has not ended".into()))),
        Some(_) => Err(error_response(Error::Forbidden("the run has no complete managed model credential binding".into()))),
        None => Err(error_response(Error::NotFound(format!("agent run {run_id}")))),
    }
}

/// REQ-ACI-016: issue the advisor deployment credential pinned to this live run. The profile and
/// advisor deployment versions come from the run's immutable bindings; catalog updates cannot redirect
/// the credential to a newer advisor. The key goes into the Job's Secret beside, never in place of, the
/// run's own key and grant. A deployment outside the profile's pinned advisor binding is refused.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
async fn advisor_credential(state: AppState, claims: auth::Claims, repo_id: Uuid, run_id: Uuid, request: ModelCredentialRequest) -> Result<Response, Response> {
    let other = |e: Error| error_response(e);
    let run = state.agent_runs.get(run_id).await.map_err(other)?;
    if run.repo_id.as_uuid() != repo_id {
        return Err(error_response(Error::NotFound(format!("agent run {run_id}"))));
    }
    if !matches!(run.status, metadata::AgentRunStatus::Created | metadata::AgentRunStatus::Running) {
        return Err(error_response(Error::Conflict("the run is not live: a credential is issued only to a run that has not ended".into())));
    }
    let profile_slug = run.profile_id.clone().ok_or_else(|| error_response(Error::Forbidden("the run has no profile, so no advisor".into())))?;
    let profile_version = run.profile_version.ok_or_else(|| error_response(Error::Forbidden("the run has no pinned profile version".into())))?;
    let org: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1").bind(repo_id).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
    let Some((Some(org_id),)) = org else {
        return Err(error_response(Error::Forbidden("the run repository has no model deployment organization".into())));
    };
    let profiles = state.model_catalog.list_with_deleted(Some(org_id), Some(CatalogKind::Profile)).await.map_err(other)?;
    let profile_entity = profiles.into_iter().find(|p| p.slug == profile_slug)
        .ok_or_else(|| error_response(Error::Conflict("the run's profile is no longer available".into())))?;
    let profile = state.model_catalog.get_version(profile_entity.id, profile_version).await.map_err(other)?;
    if profile.body["ready"] != true {
        return Err(error_response(Error::Conflict("the run's pinned profile is not ready".into())));
    }
    let advisor_slug = profile.body["advisor_deployment"].as_str().filter(|slug| !slug.is_empty())
        .ok_or_else(|| error_response(Error::Forbidden("the run's profile names no advisor deployment".into())))?;
    if profile.body["advisor_consultations_per_attempt"].as_u64() == Some(0) {
        return Err(error_response(Error::Forbidden("the run's profile allows no advisor consultation".into())));
    }
    let advisor_pin: Option<(Option<Uuid>, Option<i32>)> = sqlx::query_as(
        "SELECT advisor_deployment_catalog_entity_id, advisor_deployment_version FROM agent_run WHERE id = $1",
    ).bind(run_id).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
    let Some((Some(advisor_entity_id), Some(advisor_version))) = advisor_pin else {
        return Err(error_response(Error::Forbidden("the run has no pinned advisor deployment".into())));
    };
    let current = state.model_catalog.get_version(advisor_entity_id, advisor_version).await.map_err(other)?;
    if current.org_id != org_id || current.slug != advisor_slug {
        return Err(error_response(Error::Conflict("the run's advisor pin does not match its profile version".into())));
    }
    let requested_entity_id = Uuid::parse_str(&request.deployment_id).ok();
    if requested_entity_id.map_or(request.deployment_id != current.slug, |id| id != current.id) || advisor_version != request.deployment_version {
        return Err(error_response(Error::Forbidden("the requested credential is not the run's advisor".into())));
    }
    let claims = require_admin(&state, claims, current.org_id, Some(&current)).await?;
    if current.body["enabled"] != true {
        return Err(error_response(Error::Conflict("the advisor deployment is disabled".into())));
    }
    // model-deployment-token-budget task 2.4, decision 1: the advisor's own deployment is
    // quotable on its own budget (2.2); the same admission-bound key rule applies to it.
    if current.body.get("token_limit").and_then(Value::as_i64).is_some() {
        let admitted: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND agent_run_id = $2 AND request_state = 'reserved' LIMIT 1",
        ).bind(current.id).bind(run_id).fetch_optional(&state.db_pool).await
            .map_err(|e| other(Error::Other(e.to_string())))?;
        if admitted.is_none() {
            return Err(error_response(Error::Forbidden("the run has no live admitted model request on the advisor deployment's token budget".into())));
        }
    }
    let provider_slug = current.body["provider"].as_str().unwrap_or_default();
    let providers = state.model_catalog.list(Some(org_id), Some(CatalogKind::Provider)).await.map_err(other)?;
    let provider = providers.iter().find(|p| p.slug == provider_slug).filter(|p| p.body["enabled"] == true)
        .ok_or_else(|| error_response(Error::Conflict("the advisor's model provider was revoked or disabled".into())))?;
    let secret_ref = &provider.body["secret_ref"];
    let (Some("platform"), Some(name), Some(version)) = (secret_ref["store"].as_str(), secret_ref["name"].as_str(), secret_ref["version"].as_i64().and_then(|v| i32::try_from(v).ok())) else {
        return Err(error_response(Error::Conflict("the advisor's provider key is not in the platform SecretStore".into())));
    };
    let row: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3")
        .bind(org_id).bind(name).bind(version).fetch_optional(&state.db_pool).await.map_err(|e| error_response(Error::Other(e.to_string())))?;
    let Some((secret_id,)) = row else { return Err(error_response(Error::Conflict("the advisor's model credential was revoked or rotated".into()))); };
    let value = state.secret_store.resolve(SecretId::new(secret_id)).await.map_err(error_response)?;
    let value = String::from_utf8(value.as_bytes().to_vec()).map_err(|_| error_response(Error::Other("the stored key is not text".into())))?;
    let event = events::ModelCatalogChanged {
        org_id: org_id.to_string(), entity_id: Some(current.id.to_string()),
        kind: Some("secret".to_owned()), slug: Some(name.to_owned()), version: Some(version),
        action: "advisor_secret_resolved".to_owned(), actor: claims.subject.clone(),
        occurred_at: chrono::Utc::now().to_rfc3339(), run_id: Some(run_id.to_string()),
    };
    let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
    outbox::record_event(&state.db_pool, org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &format!("resolve:{run_id}:{}", Uuid::new_v4()), &payload)
        .await.map_err(|e| error_response(Error::Other(format!("could not record the resolution: {e}"))))?;
    let mut response = Json(ModelCredentialResponse { name: name.to_owned(), version, value }).into_response();
    response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod skill_tool_tests {
    use super::*;
    use serde_json::json;

    fn registered() -> Vec<String> {
        ["semantic_search_specifications", "get_requirement", "find_code_references"].map(str::to_owned).to_vec()
    }

    /// `model-skill-binding` REQ-MSB-003: the tools a model is shown are written the
    /// way the worker matches them (`mcp__<registered name>`). A name that matches
    /// nothing would leave the model without that tool and without any error.
    #[test]
    fn only_registered_tools_written_in_the_workers_form_are_accepted() {
        let ok = json!({"skills": {"max_chars": 4000, "form": "json-call", "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]}});
        assert!(skill_tool_problem(&ok, &registered()).is_none());
        for (label, tools, needle) in [
            ("an unknown tool", json!(["mcp__semantic_search_requirements"]), "mcp__semantic_search_requirements"),
            ("a bare registry name", json!(["get_requirement"]), "get_requirement"),
            ("a duplicate", json!(["mcp__get_requirement", "mcp__get_requirement"]), "twice"),
            ("something that is not a name", json!([5]), "text"),
        ] {
            let body = json!({"skills": {"max_chars": 4000, "form": "json-call", "tools": tools}});
            let problem = skill_tool_problem(&body, &registered()).unwrap_or_else(|| panic!("{label} must be refused"));
            assert!(problem.contains(needle), "{label}: {problem}");
        }
        assert!(skill_tool_problem(&json!({"skills": {"max_chars": 4000, "form": "json-call", "tools": null}}), &registered()).is_none(), "no list is fine");
        assert!(skill_tool_problem(&json!({"skills": null}), &registered()).is_none());
        assert!(skill_tool_problem(&json!({"model_id": "m"}), &registered()).is_none());
    }

    /// agent-coding-iteration REQ-ACI-019: a `platform` stage names a
    /// primitive the controller really has, and a `model` stage's tools are
    /// written the way the worker matches them, the same cross-reference
    /// check `only_registered_tools_written_in_the_workers_form_are_accepted`
    /// above already gives a deployment's `skills.tools`.
    #[test]
    fn process_stages_name_only_primitives_and_tools_the_platform_has() {
        let ok = json!({"stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "plan", "kind": "model", "skills": ["plan-v1"], "tools": ["mcp__find_code_references"]},
        ]});
        assert!(process_stage_problem(&ok, &registered()).is_none());

        let unknown_primitive = json!({"stages": [{"name": "guess", "kind": "platform"}]});
        let problem = process_stage_problem(&unknown_primitive, &registered()).expect("an unknown platform primitive must be refused");
        assert!(problem.contains("guess"), "{problem}");

        let unknown_tool = json!({"stages": [{"name": "plan", "kind": "model", "skills": ["plan-v1"], "tools": ["mcp__no_such_tool"]}]});
        let problem = process_stage_problem(&unknown_tool, &registered()).expect("an unknown tool must be refused");
        assert!(problem.contains("mcp__no_such_tool"), "{problem}");

        let bare_tool = json!({"stages": [{"name": "plan", "kind": "model", "skills": ["plan-v1"], "tools": ["find_code_references"]}]});
        assert!(process_stage_problem(&bare_tool, &registered()).is_some(), "a bare registry name (no mcp__ prefix) is refused");

        assert!(process_stage_problem(&json!({"model_id": "m"}), &registered()).is_none(), "not a process body at all");
        assert!(process_stage_problem(&json!({"stages": [{"name": "plan", "kind": "model", "skills": ["plan-v1"]}]}), &registered()).is_none(), "a model stage without tools is fine");
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking.
#[allow(clippy::unwrap_used, clippy::panic)]
mod deployment_budget_retry_tests {
    use super::*;
    use chrono::{DateTime, TimeZone};
    use common::RepoId;

    fn known_event(recorded_at: DateTime<chrono::Utc>, input: i64, output: i64) -> metadata::DeploymentTokenUsageEvent {
        metadata::DeploymentTokenUsageEvent {
            id: Uuid::new_v4(),
            deployment_catalog_entity_id: Uuid::new_v4(),
            repo_id: RepoId::new(Uuid::new_v4()),
            agent_run_id: Uuid::new_v4(),
            request_key: Uuid::new_v4().to_string(),
            origin: "explore".into(),
            input_tokens: Some(input),
            output_tokens: Some(output),
            is_unknown: false,
            request_state: "known".into(),
            request_outcome: "success".into(),
            reserved_tokens: 0,
            estimated_input_tokens: input,
            server_recorded_at: recorded_at,
        }
    }

    // Window 3600 s, limit 1000. One known response of 500 tokens recorded 600 s ago.
    fn one_response_snapshot(now: DateTime<chrono::Utc>) -> metadata::DeploymentTokenBudgetSnapshot {
        metadata::DeploymentTokenBudgetSnapshot {
            now,
            history_started_at: None,
            events: vec![known_event(now - chrono::Duration::seconds(600), 300, 200)],
            diagnostic_events: vec![],
        }
    }

    #[test]
    fn a_refused_request_waits_until_its_own_reservation_fits() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap();
        let snapshot = one_response_snapshot(now);
        let usage = deployment_budget_usage(&snapshot, 500);
        // 500 used, room for 500; the refused request needs 800 (300 input + 500 output cap).
        let retry_at = deployment_budget_retry_at(&snapshot, &usage, 1000, 3600, 800);
        // Retry only once the 600 s-old response leaves the window: now - 600 s + 3600 s.
        assert_eq!(retry_at, Some(now + chrono::Duration::seconds(3000)));
    }

    #[test]
    fn a_request_larger_than_the_limit_never_waits() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap();
        let snapshot = one_response_snapshot(now);
        let usage = deployment_budget_usage(&snapshot, 500);
        // 1200 needed > 1000 limit: no window expiry can ever admit it.
        assert_eq!(deployment_budget_retry_at(&snapshot, &usage, 1000, 3600, 1200), None);
    }

    #[test]
    fn a_request_that_fits_now_is_retried_now() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap();
        let snapshot = one_response_snapshot(now);
        let usage = deployment_budget_usage(&snapshot, 500);
        assert_eq!(deployment_budget_retry_at(&snapshot, &usage, 1000, 3600, 500), Some(now));
    }
}
