//! Task Reference API (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8) —
//! two concerns, one module, mirroring `crates/metadata::task_reference`
//! itself: org-admin CRUD over which regex patterns extract references
//! (`task_reference_pattern`), and a repo-scoped read of what got
//! matched and resolved on one commit (`task_reference`, written by
//! `indexer::spawn_consumer`'s extraction step — no route creates these
//! directly).
//!
//! | route | requires |
//! |---|---|
//! | `GET /orgs/{id}/task-reference-patterns` | `admin` on the org |
//! | `POST /orgs/{id}/task-reference-patterns` | `admin` on the org |
//! | `DELETE /orgs/{id}/task-reference-patterns/{pattern_id}` | `admin` on the org |
//! | `GET /repos/{id}/commits/{sha}/task-references` | `read` on the repo |
//!
//! `admin`, not `write` or `grant` — matching `branch_protection.rs`'s
//! own reasoning: which patterns extract task references is a
//! structural, org-wide policy choice, not an ordinary write, but it
//! doesn't touch who may do what (`grant`'s narrower territory).
//!
//! Patterns are **not** editable in place, same reasoning as
//! `branch_protection.rs`/`role_bindings.rs`: change one by deleting and
//! re-creating it.

use crate::authn;
use crate::orgs::authorize as authorize_org;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, Oid, OrgId, RepoId};
use metadata::{TaskReference, TaskReferencePattern};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "task reference API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

async fn authorize_repo(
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

#[derive(Debug, Deserialize)]
pub struct CreatePatternRequest {
    pub tracker_name: String,
    pub pattern: String,
}

#[derive(Debug, Serialize)]
pub struct TaskReferencePatternResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    pub tracker_name: String,
    pub pattern: String,
}

impl From<TaskReferencePattern> for TaskReferencePatternResponse {
    fn from(p: TaskReferencePattern) -> Self {
        Self {
            id: p.id,
            org_id: p.org_id,
            tracker_name: p.tracker_name,
            pattern: p.pattern,
        }
    }
}

pub async fn list_patterns(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    let org_id = OrgId::new(id);
    if let Err(response) = authorize_org(&state, &headers, org_id, Action::Admin).await {
        return response;
    }
    match state.task_references.list_patterns(id).await {
        Ok(patterns) => Json(
            patterns
                .into_iter()
                .map(TaskReferencePatternResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn create_pattern(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreatePatternRequest>,
) -> impl IntoResponse {
    let org_id = OrgId::new(id);
    let claims = match authorize_org(&state, &headers, org_id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.tracker_name.is_empty() {
        return error_response(Error::InvalidInput(
            "tracker_name must not be empty".to_string(),
        ));
    }
    if let Err(e) = regex::Regex::new(&req.pattern) {
        return error_response(Error::InvalidInput(format!(
            "pattern is not a valid regex: {e}"
        )));
    }

    match state
        .task_references
        .create_pattern(Uuid::new_v4(), id, &req.tracker_name, &req.pattern)
        .await
    {
        Ok(pattern) => {
            tracing::info!(
                actor = %claims.subject, org_id = %org_id, tracker_name = %pattern.tracker_name,
                pattern = %pattern.pattern, "task reference pattern created"
            );
            (
                StatusCode::CREATED,
                Json(TaskReferencePatternResponse::from(pattern)),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn delete_pattern(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, pattern_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let org_id = OrgId::new(id);
    let claims = match authorize_org(&state, &headers, org_id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    match state.task_references.delete_pattern(id, pattern_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, org_id = %org_id, pattern_id = %pattern_id, "task reference pattern deleted");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Serialize)]
pub struct TaskReferenceResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub sha: String,
    pub reference_text: String,
    pub tracker_name: String,
    pub resolved_title: Option<String>,
}

impl From<TaskReference> for TaskReferenceResponse {
    fn from(r: TaskReference) -> Self {
        Self {
            id: r.id,
            repo_id: r.repo_id.as_uuid(),
            sha: r.sha.as_str().to_string(),
            reference_text: r.reference_text,
            tracker_name: r.tracker_name,
            resolved_title: r.resolved_title,
        }
    }
}

pub async fn list_references(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, sha)): Path<(Uuid, String)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize_repo(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    match state.task_references.list_references(repo_id, &sha).await {
        Ok(refs) => Json(
            refs.into_iter()
                .map(TaskReferenceResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}
