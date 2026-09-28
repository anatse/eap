//! Repository-level overrides for the deployment's Agent Run action limits.
//! The endpoint records policy only; changing live enforcement is task 1.2.

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use common::{Error, RepoId};
use metadata::AgentRunActionBudgetOverrides;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct SetAgentRunActionBudgetRequest {
    pub low_actions: Option<i64>,
    pub medium_actions: Option<i64>,
    pub high_actions: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AgentRunActionBudgetResponse {
    pub repo_id: uuid::Uuid,
    pub low_actions: Option<i64>,
    pub medium_actions: Option<i64>,
    pub high_actions: Option<i64>,
    pub effective_low_actions: i64,
    pub effective_medium_actions: i64,
    pub effective_high_actions: i64,
    pub low_source: &'static str,
    pub medium_source: &'static str,
    pub high_source: &'static str,
}

fn error_response(error: Error) -> axum::response::Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Forbidden(_) => authn::forbidden(error),
        other => {
            tracing::error!(error = %other, "Agent Run action-budget API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    id: RepoId,
    action: Action,
) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

async fn response(state: &AppState, id: uuid::Uuid) -> Result<AgentRunActionBudgetResponse, Error> {
    let overrides = state
        .agent_run_action_budgets
        .get_repo(RepoId::new(id))
        .await?;
    let defaults = state.agent_run_budget_config;
    Ok(AgentRunActionBudgetResponse {
        repo_id: id,
        low_actions: overrides.low_actions,
        medium_actions: overrides.medium_actions,
        high_actions: overrides.high_actions,
        effective_low_actions: overrides.low_actions.unwrap_or(defaults.low_actions),
        effective_medium_actions: overrides.medium_actions.unwrap_or(defaults.medium_actions),
        effective_high_actions: overrides.high_actions.unwrap_or(defaults.high_actions),
        low_source: if overrides.low_actions.is_some() {
            "repository"
        } else {
            "deployment"
        },
        medium_source: if overrides.medium_actions.is_some() {
            "repository"
        } else {
            "deployment"
        },
        high_source: if overrides.high_actions.is_some() {
            "repository"
        } else {
            "deployment"
        },
    })
}

pub async fn get_repo_overrides(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> impl IntoResponse {
    if let Err(response) = authorize(&state, &headers, RepoId::new(id), Action::Read).await {
        return response;
    }
    match response(&state, id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn set_repo_overrides(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(request): Json<SetAgentRunActionBudgetRequest>,
) -> impl IntoResponse {
    let claims = match authorize(&state, &headers, RepoId::new(id), Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let overrides = AgentRunActionBudgetOverrides {
        low_actions: request.low_actions,
        medium_actions: request.medium_actions,
        high_actions: request.high_actions,
    };
    if let Err(error) = overrides.validate() {
        return error_response(error);
    }
    if let Err(error) = state
        .agent_run_action_budgets
        .set_repo(RepoId::new(id), overrides, &claims.subject)
        .await
    {
        return error_response(error);
    }
    match response(&state, id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn clear_repo_overrides(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
) -> impl IntoResponse {
    let claims = match authorize(&state, &headers, RepoId::new(id), Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state
        .agent_run_action_budgets
        .clear_repo(RepoId::new(id))
        .await
    {
        return error_response(error);
    }
    tracing::info!(actor = %claims.subject, repo_id = %id, "repository Agent Run action-budget overrides cleared");
    StatusCode::NO_CONTENT.into_response()
}