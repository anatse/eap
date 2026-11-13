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
use metadata::MergeRequest;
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

/// The shas of the commits a merge request adds (`target..source`; for a merged one, the two parents of its merge commit), and the
/// repositories whose executions can check them: the target, and the source when the merge request comes from a fork.
async fn commits_of_merge_request(state: &AppState, mr: &MergeRequest) -> Result<(Vec<Uuid>, Vec<String>), common::Error> {
    let (target_tip, source_tip) = crate::merge_requests::resolve_mr_diff_tips(state, mr.target_repo_id, mr, mr.id).await?;
    let commits = state.git_backend.commit_log(mr.target_repo_id, Some(target_tip), source_tip).await?;
    let mut repo_ids = vec![mr.target_repo_id.as_uuid()];
    if mr.source_repo_id != mr.target_repo_id {
        repo_ids.push(mr.source_repo_id.as_uuid());
    }
    Ok((repo_ids, commits.into_iter().map(|commit| commit.oid.to_string()).collect()))
}

/// `GET /repos/{id}/merge-requests/{mr_id}/validation-executions`: the validation executions that check the commits of this merge
/// request, newest first. They belong to it: merging or closing it stops those that still run.
pub async fn list_for_merge_request(State(state): State<AppState>, headers: HeaderMap, Path((id, mr_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Some(response) = refusal(&state, &headers, repo_id).await {
        return response;
    }
    let mr = match state.merge_requests.get(mr_id).await {
        Ok(mr) if mr.target_repo_id == repo_id => mr,
        Ok(_) | Err(common::Error::NotFound(_)) => return (StatusCode::NOT_FOUND, "merge request not found").into_response(),
        Err(error) => {
            tracing::error!(%error, %mr_id, "failed to load a merge request for its validation executions");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to load the merge request").into_response();
        }
    };
    let result = async {
        let (repo_ids, shas) = commits_of_merge_request(&state, &mr).await?;
        metadata::PostgresValidationExecutionRepository::new(state.db_pool.clone()).list_for_commits(&repo_ids, &shas, DEFAULT_LIMIT).await
    }
    .await;
    match result {
        Ok(rows) => Json(rows.into_iter().map(validation_execution_item).collect::<Vec<_>>()).into_response(),
        Err(error) => {
            tracing::error!(%error, %mr_id, "failed to list the validation executions of a merge request");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list the validation executions").into_response()
        }
    }
}

/// Called after a merge request was merged or closed: its validations that still run are of no use, so they stop. Best effort: a failure is
/// logged and never fails the merge or the close; an execution of a runner that cannot be stopped stays and is logged.
pub async fn stop_validations_of_merge_request(state: &AppState, mr: &MergeRequest) {
    stop_validations_of_merge_request_except(state, mr, None).await;
}

/// Like [`stop_validations_of_merge_request`] but leaves the executions of `keep_sha` alone: a new push to the branch supersedes the
/// validations of its older commits, and the validation of the new tip is the one that stays.
pub async fn stop_validations_of_merge_request_except(state: &AppState, mr: &MergeRequest, keep_sha: Option<&str>) {
    let active = async {
        let (repo_ids, mut shas) = commits_of_merge_request(state, mr).await?;
        if let Some(keep_sha) = keep_sha {
            shas.retain(|sha| sha != keep_sha);
        }
        metadata::PostgresValidationExecutionRepository::new(state.db_pool.clone()).active_for_commits(&repo_ids, &shas).await
    }
    .await;
    let active = match active {
        Ok(active) => active,
        Err(error) => {
            tracing::warn!(%error, mr_id = %mr.id, "could not find the validation executions of a merge request to stop");
            return;
        }
    };
    for (execution_repo_id, execution_id) in active {
        match agentgw::cancel_validation_execution(&state.db_pool, state.check_runs.as_ref(), RepoId::new(execution_repo_id), execution_id).await {
            Ok(cancelled) => tracing::info!(mr_id = %mr.id, %execution_id, status = %cancelled.status, "validation execution stopped with its merge request"),
            Err(error) => tracing::warn!(%error, mr_id = %mr.id, %execution_id, "could not stop a validation execution of a merge request"),
        }
    }
}
