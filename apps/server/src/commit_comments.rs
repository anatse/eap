//! Commit Comment API (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8) —
//! general or inline comments anchored to a commit SHA, independent of
//! any MR. Storage lives in `crates/metadata::commit_comment`; this
//! module owns authorization, request validation, and the REST surface,
//! the same split every other metadata submodule uses (see
//! `check_runs.rs`).
//!
//! | route | requires |
//! |---|---|
//! | `POST /repos/{id}/commits/{sha}/comments` | `write` on the repo |
//! | `GET /repos/{id}/commits/{sha}/comments` | `read` on the repo |
//!
//! `write`, matching `check_runs.rs`'s own reasoning — commenting on a
//! commit is not a structural change, just an ordinary collaboration
//! action any pusher-equivalent identity may take.
//!
//! **`file_path`/`line` must both be present or both absent** —
//! `crates/metadata::commit_comment`'s own doc places this rule here,
//! at the API layer, not as a database constraint doing double duty as
//! business logic.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId};
use metadata::CommitComment;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "commit comment API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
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

#[derive(Debug, Deserialize)]
pub struct CreateCommentRequest {
    pub body: String,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub line: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct CommitCommentResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub sha: String,
    pub author_subject: String,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
    pub created_at: DateTime<Utc>,
}

impl From<CommitComment> for CommitCommentResponse {
    fn from(c: CommitComment) -> Self {
        Self {
            id: c.id,
            repo_id: c.repo_id.as_uuid(),
            sha: c.sha.as_str().to_string(),
            author_subject: c.author_subject,
            body: c.body,
            file_path: c.file_path,
            line: c.line,
            created_at: c.created_at,
        }
    }
}

pub async fn create_comment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, sha)): Path<(Uuid, String)>,
    Json(req): Json<CreateCommentRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    if req.body.is_empty() {
        return error_response(Error::InvalidInput("body must not be empty".to_string()));
    }
    if req.file_path.is_some() != req.line.is_some() {
        return error_response(Error::InvalidInput(
            "file_path and line must both be set (an inline comment) or both omitted (a general comment)".to_string(),
        ));
    }

    match state
        .commit_comments
        .create_comment(
            Uuid::new_v4(),
            repo_id,
            &sha,
            &claims.subject,
            &req.body,
            req.file_path.as_deref(),
            req.line,
        )
        .await
    {
        Ok(comment) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, sha = %sha, "commit comment created");
            (
                StatusCode::CREATED,
                Json(CommitCommentResponse::from(comment)),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn list_comments(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, sha)): Path<(Uuid, String)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    match state.commit_comments.list_comments(repo_id, &sha).await {
        Ok(comments) => Json(
            comments
                .into_iter()
                .map(CommitCommentResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}
