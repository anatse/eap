//! `repo_default_reviewer` admin API (backlog item 3,
//! `tasks/impove_05_09.md`): "В настройках MR для репозитория дать
//! возможность настроить дефолтных ревьюверов" — a flat, repo-scoped
//! list of subjects auto-suggested as reviewers on every new merge
//! request against this repo, GitLab's own "default merge request
//! reviewers" concept.
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/default-reviewers` | `read` on the repo |
//! | `POST /repos/{id}/default-reviewers` | `admin` on the repo |
//! | `DELETE /repos/{id}/default-reviewers/{subject}` | `admin` on the repo |
//!
//! `admin` to change the list (the same bar `branch_protection.rs`
//! already sets for this repo's own MR-settings page), `read` to see it
//! — every contributor benefits from seeing who's expected to review,
//! not just whoever can change the setting.
//!
//! **A subject is never validated against Keycloak/PATs at add time.**
//! Same posture `branch_protection.rs`'s own `allowed_pushers` already
//! takes: this is a suggestion list, not a capability grant, so a typo'd
//! or since-departed subject is harmless (it just never shows up as a
//! real match) rather than something this route needs to police.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::RepoId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(e: common::Error) -> Response {
    match e {
        common::Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        common::Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "default-reviewers API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Serialize)]
pub struct DefaultReviewersResponse {
    pub subjects: Vec<String>,
}

pub async fn list_default_reviewers(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match state.repo_default_reviewers.list(repo_id).await {
        Ok(subjects) => Json(DefaultReviewersResponse { subjects }).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AddDefaultReviewerRequest {
    pub subject: String,
}

pub async fn add_default_reviewer(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<AddDefaultReviewerRequest>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Admin).await {
        return response;
    }
    if req.subject.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "subject must not be empty").into_response();
    }
    if let Err(e) = state.repo_default_reviewers.add(repo_id, req.subject.trim()).await {
        return error_response(e);
    }
    match state.repo_default_reviewers.list(repo_id).await {
        Ok(subjects) => (StatusCode::CREATED, Json(DefaultReviewersResponse { subjects })).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn remove_default_reviewer(State(state): State<AppState>, headers: HeaderMap, Path((id, subject)): Path<(Uuid, String)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Admin).await {
        return response;
    }
    match state.repo_default_reviewers.remove(repo_id, &subject).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}
