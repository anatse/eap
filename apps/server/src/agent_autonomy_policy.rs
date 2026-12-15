//! S4 `agent-autonomy-policy` settings API (REQ-AAU-001/004).
//!
//! `GET /repos/{id}/agent-autonomy-policy` returns the effective inherited
//! mode; `PUT`/`DELETE` set or clear the repository row (admin). The
//! organization row is the upper mandatory/default level; it can only be
//! changed by an organization admin. The mode is a policy setting, never an
//! authorization grant.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, OrgId, RepoId};
use metadata::{AutonomyMode, ResolvedAutonomyPolicy};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct SetAutonomyPolicyRequest {
    pub mode: String,
    #[serde(default)]
    pub mandatory: bool,
}

#[derive(Debug, Serialize)]
pub struct EffectiveAutonomyPolicyResponse {
    pub repo_id: uuid::Uuid,
    pub mode: String,
    pub source: String,
    pub source_org_path: Option<String>,
    pub mandatory: bool,
}

fn response(repo_id: RepoId, resolved: ResolvedAutonomyPolicy) -> Json<EffectiveAutonomyPolicyResponse> {
    Json(EffectiveAutonomyPolicyResponse {
        repo_id: repo_id.as_uuid(),
        mode: resolved.mode.as_str().to_string(),
        source: resolved.source.as_str().to_string(),
        source_org_path: resolved.source_org_path,
        mandatory: resolved.mandatory,
    })
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "agent-autonomy-policy API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, resource: Resource, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, resource, action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

#[allow(clippy::result_large_err)] // The handlers already return the API error response directly.
async fn effective(state: &AppState, repo_id: RepoId) -> Result<Json<EffectiveAutonomyPolicyResponse>, axum::response::Response> {
    metadata::agent_autonomy_policy::resolve_for(&state.db_pool, repo_id, &[], AutonomyMode::StrictControl, false)
        .await
        .map(|resolved| response(repo_id, resolved))
        .map_err(error_response)
}

async fn reject_agent(state: &AppState, headers: &HeaderMap) -> Option<axum::response::Response> {
    if crate::agent_runs::token_kind(state, headers).await == "agent" {
        return Some((StatusCode::FORBIDDEN, "only a person may change the autonomy mode").into_response());
    }
    None
}

pub async fn get_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, Resource::Repository(repo_id), Action::Read).await {
        return response;
    }
    match effective(&state, repo_id).await {
        Ok(json) => json.into_response(),
        Err(response) => response,
    }
}

pub async fn set_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>, Json(req): Json<SetAutonomyPolicyRequest>) -> impl IntoResponse {
    if let Some(response) = reject_agent(&state, &headers).await { return response; }
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, Resource::Repository(repo_id), Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let Some(mode) = AutonomyMode::parse(&req.mode) else {
        return error_response(Error::InvalidInput("mode must be strict_control or standard_engineering_autonomy".into()));
    };
    if let Err(error) = sqlx::query("UPDATE repository SET autonomy_mode = $2, autonomy_mandatory = $3 WHERE id = $1")
        .bind(repo_id.as_uuid()).bind(mode.as_str()).bind(req.mandatory).execute(&state.db_pool).await
    {
        return error_response(Error::Other(error.to_string()));
    }
    tracing::info!(actor = %claims.subject, repo_id = %repo_id, mode = mode.as_str(), mandatory = req.mandatory, "repository autonomy mode set");
    match effective(&state, repo_id).await {
        Ok(json) => json.into_response(),
        Err(response) => response,
    }
}

pub async fn clear_repo(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    if let Some(response) = reject_agent(&state, &headers).await { return response; }
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, Resource::Repository(repo_id), Action::Admin).await {
        return response;
    }
    if let Err(error) = sqlx::query("UPDATE repository SET autonomy_mode = NULL, autonomy_mandatory = false WHERE id = $1")
        .bind(repo_id.as_uuid()).execute(&state.db_pool).await
    {
        return error_response(Error::Other(error.to_string()));
    }
    match effective(&state, repo_id).await {
        Ok(json) => json.into_response(),
        Err(response) => response,
    }
}

pub async fn set_org(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>, Json(req): Json<SetAutonomyPolicyRequest>) -> impl IntoResponse {
    if let Some(response) = reject_agent(&state, &headers).await { return response; }
    let org_id = OrgId::new(id);
    let claims = match authorize(&state, &headers, Resource::Organization(org_id), Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let Some(mode) = AutonomyMode::parse(&req.mode) else {
        return error_response(Error::InvalidInput("mode must be strict_control or standard_engineering_autonomy".into()));
    };
    if let Err(error) = sqlx::query("UPDATE organization SET autonomy_mode = $2, autonomy_mandatory = $3 WHERE id = $1 AND repo_id IS NULL")
        .bind(org_id.as_uuid()).bind(mode.as_str()).bind(req.mandatory).execute(&state.db_pool).await
    {
        return error_response(Error::Other(error.to_string()));
    }
    tracing::info!(actor = %claims.subject, org_id = %org_id, mode = mode.as_str(), mandatory = req.mandatory, "organization autonomy mode set");
    Json(serde_json::json!({"org_id": id, "mode": mode.as_str(), "mandatory": req.mandatory})).into_response()
}

pub async fn clear_org(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    if let Some(response) = reject_agent(&state, &headers).await { return response; }
    let org_id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, Resource::Organization(org_id), Action::Admin).await {
        return response;
    }
    if let Err(error) = sqlx::query("UPDATE organization SET autonomy_mode = NULL, autonomy_mandatory = false WHERE id = $1 AND repo_id IS NULL")
        .bind(org_id.as_uuid()).execute(&state.db_pool).await
    {
        return error_response(Error::Other(error.to_string()));
    }
    Json(serde_json::json!({"org_id": id, "mode": null})).into_response()
}
