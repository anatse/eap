//! The repository's own limit on how many rework tasks one check context may breed in a row (`rework.rs`).

use crate::{authn, rework::DEFAULT_REWORK_LIMIT, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use common::{Error, RepoId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct SetReworkLimitRequest {
    pub max_consecutive: i64,
}

#[derive(Debug, Serialize)]
pub struct ReworkLimitResponse {
    pub repo_id: uuid::Uuid,
    pub max_consecutive: i64,
    pub default: i64,
    pub is_default: bool,
    /// Check contexts that reached the limit and wait for a person, until they turn green.
    pub stopped_contexts: Vec<StoppedContext>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct StoppedContext {
    pub context: String,
    pub source_sha: String,
    pub consecutive: i32,
}

fn error_response(error: Error) -> axum::response::Response {
    match error {
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Forbidden(_) => authn::forbidden(error),
        other => {
            tracing::error!(error = %other, "rework limit request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

async fn response(state: &AppState, id: uuid::Uuid) -> Result<ReworkLimitResponse, Error> {
    let stored: Option<i64> = sqlx::query_scalar("SELECT max_consecutive::bigint FROM repo_rework_limit WHERE repo_id = $1").bind(id).fetch_optional(&state.db_pool).await.map_err(|e| Error::Other(e.to_string()))?;
    let stopped_contexts: Vec<StoppedContext> = sqlx::query_as("SELECT context, source_sha, consecutive FROM agent_rework_stop WHERE repo_id = $1 ORDER BY context").bind(id).fetch_all(&state.db_pool).await.map_err(|e| Error::Other(e.to_string()))?;
    Ok(ReworkLimitResponse { repo_id: id, max_consecutive: stored.unwrap_or(DEFAULT_REWORK_LIMIT), default: DEFAULT_REWORK_LIMIT, is_default: stored.is_none(), stopped_contexts })
}

pub async fn get_limit(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    if let Err(response) = authorize(&state, &headers, RepoId::new(id), Action::Read).await { return response; }
    match response(&state, id).await { Ok(value) => Json(value).into_response(), Err(error) => error_response(error) }
}

pub async fn set_limit(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>, Json(request): Json<SetReworkLimitRequest>) -> impl IntoResponse {
    let claims = match authorize(&state, &headers, RepoId::new(id), Action::Admin).await { Ok(claims) => claims, Err(response) => return response };
    if !(1..=50).contains(&request.max_consecutive) {
        return error_response(Error::InvalidInput("max_consecutive must be between 1 and 50".into()));
    }
    if let Err(error) = sqlx::query("INSERT INTO repo_rework_limit (repo_id, max_consecutive, updated_by) VALUES ($1, $2, $3) ON CONFLICT (repo_id) DO UPDATE SET max_consecutive = EXCLUDED.max_consecutive, updated_by = EXCLUDED.updated_by, updated_at = now()")
        .bind(id).bind(request.max_consecutive as i32).bind(&claims.subject).execute(&state.db_pool).await {
        return error_response(Error::Other(error.to_string()));
    }
    match response(&state, id).await { Ok(value) => Json(value).into_response(), Err(error) => error_response(error) }
}

pub async fn clear_limit(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    if let Err(response) = authorize(&state, &headers, RepoId::new(id), Action::Admin).await { return response; }
    if let Err(error) = sqlx::query("DELETE FROM repo_rework_limit WHERE repo_id = $1").bind(id).execute(&state.db_pool).await {
        return error_response(Error::Other(error.to_string()));
    }
    match response(&state, id).await { Ok(value) => Json(value).into_response(), Err(error) => error_response(error) }
}
