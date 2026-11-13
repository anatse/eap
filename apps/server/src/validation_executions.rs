//! `GET /repos/{id}/validation-executions` and `.../{execution_id}` (durable-validation-runtime REQ-VAL-002): the web page's own
//! read of the validation Jobs of a repository. Same rows and same masked, bounded log as the MCP tools
//! `list_validation_executions` / `get_validation_execution`; never the manifest, the Job identity or the clone URL.
//!
//! `Action::Read`-gated like the other history routes. An id of another repository is `404`, so an id alone reveals nothing.

use crate::authn;
use crate::state::AppState;
use agentgw::{readable_validation_logs, validation_execution_item, ValidationExecutionItem, VALIDATION_LOG_BYTE_LIMIT};
use auth::authz::{Action, Resource};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use common::RepoId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const DEFAULT_LIMIT: i64 = 50;
const DEFAULT_LOG_BYTES: usize = 32 * 1024;

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct GetQuery {
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct ValidationExecutionDetail {
    #[serde(flatten)]
    pub execution: ValidationExecutionItem,
    pub logs: String,
    pub logs_truncated: bool,
}

/// `Some(response)` when the caller must be turned away.
async fn refusal(state: &AppState, headers: &HeaderMap, repo_id: RepoId) -> Option<Response> {
    let claims = match authn::authenticate(state, headers).await {
        Ok(claims) => claims,
        Err(response) => return Some(response),
    };
    state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await.err().map(authn::forbidden)
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<ListQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Some(response) = refusal(&state, &headers, repo_id).await {
        return response;
    }
    match metadata::PostgresValidationExecutionRepository::new(state.db_pool.clone()).list_in_repo(repo_id, query.limit.unwrap_or(DEFAULT_LIMIT)).await {
        Ok(rows) => Json(rows.into_iter().map(validation_execution_item).collect::<Vec<_>>()).into_response(),
        Err(error) => {
            tracing::error!(%error, %repo_id, "failed to list validation executions");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list validation executions").into_response()
        }
    }
}

pub async fn get(State(state): State<AppState>, headers: HeaderMap, Path((id, execution_id)): Path<(Uuid, Uuid)>, Query(query): Query<GetQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Some(response) = refusal(&state, &headers, repo_id).await {
        return response;
    }
    match metadata::PostgresValidationExecutionRepository::new(state.db_pool.clone()).view_in_repo(repo_id, execution_id).await {
        Ok(view) => {
            let max_bytes = query.max_bytes.map_or(DEFAULT_LOG_BYTES, |bytes| bytes.clamp(1_024, VALIDATION_LOG_BYTE_LIMIT));
            let (logs, logs_truncated) = readable_validation_logs(&view.logs, max_bytes);
            Json(ValidationExecutionDetail { execution: validation_execution_item(view.summary), logs, logs_truncated }).into_response()
        }
        Err(common::Error::NotFound(_)) => (StatusCode::NOT_FOUND, "no such validation execution in this repository").into_response(),
        Err(error) => {
            tracing::error!(%error, %repo_id, %execution_id, "failed to read a validation execution");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to read the validation execution").into_response()
        }
    }
}

/// `POST /repos/{id}/validation-executions/{execution_id}/cancel`: stop an execution (durable-validation-runtime 2.4). Needs the Write
/// right, like starting one. A queued execution ends at once; a running one is marked and its dispatcher deletes the Job.
pub async fn cancel(State(state): State<AppState>, headers: HeaderMap, Path((id, execution_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await {
        return authn::forbidden(error);
    }
    match agentgw::cancel_validation_execution(&state.db_pool, state.check_runs.as_ref(), repo_id, execution_id).await {
        Ok(cancelled) => Json(serde_json::json!({ "execution_id": execution_id, "status": cancelled.status })).into_response(),
        Err(common::Error::NotFound(_)) => (StatusCode::NOT_FOUND, "no such validation execution in this repository").into_response(),
        Err(common::Error::InvalidInput(message)) => (StatusCode::CONFLICT, message).into_response(),
        Err(error) => {
            tracing::error!(%error, %repo_id, %execution_id, "failed to cancel a validation execution");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to cancel the validation execution").into_response()
        }
    }
}
