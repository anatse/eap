//! `mirror_config` admin API (P3-7, `ARCHITECTURE.md` §4.7).
//!
//! | route | requires |
//! |---|---|
//! | `POST /repos/{id}/mirrors` | `admin` on the repo |
//!
//! `admin`, matching `branch_protection.rs`'s own reasoning: configuring
//! a pull-mirror is a structural change to the repository (an external
//! remote will now write objects/refs into it on a schedule this caller
//! doesn't control moment-to-moment), the same class of decision
//! `Action::Admin` already covers.
//!
//! Only `POST` for now — no list/delete route yet. `MirrorRepository`
//! itself has everything a list/delete route would need
//! (`list_all_mirrors` today is unscoped/global, used by the scheduler;
//! a real per-repo list/delete route is a small, real, deliberately
//! deferred addition, not a gap hidden behind "not yet implemented" —
//! this task's own DoD is the scheduler + dedup + sync-lag baseline, not
//! full CRUD).

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, RepoId, SecretId};
use metadata::MirrorDirection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateMirrorRequest {
    pub remote_url: String,
    /// An already-resolved `SecretId` handle — minting the secret itself
    /// (encrypting the raw credential via `SecretStore::put_secret`) is a
    /// separate call the admin API doesn't do on this caller's behalf,
    /// same "resolve, don't mint" split every other `credentials_secret_id`
    /// consumer in this codebase follows.
    #[serde(default)]
    pub credentials_secret_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct MirrorResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub remote_url: String,
    pub credentials_secret_id: Option<Uuid>,
}

impl From<metadata::MirrorConfig> for MirrorResponse {
    fn from(m: metadata::MirrorConfig) -> Self {
        Self {
            id: m.id,
            repo_id: m.repo_id.as_uuid(),
            remote_url: m.remote_url,
            credentials_secret_id: m.credentials_secret_id.map(|s| s.as_uuid()),
        }
    }
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "mirror API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Authenticates, then requires `admin` on repo `id` — same shape as
/// `branch_protection::authorize`.
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), Action::Admin).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn create_mirror(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateMirrorRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }

    if req.remote_url.is_empty() {
        return error_response(Error::InvalidInput("remote_url must not be empty".to_string()));
    }

    // Same reasoning branch_protection.rs's own create_rule already
    // established for this exact repository/org shape: an org-less repo
    // has no `admin` distinct from any other authenticated caller, so a
    // mirror configured here would be one anyone could set up pointing
    // this repository's write path at any remote they choose.
    match state.metadata.get_repository(repo_id).await {
        Ok(repository) if repository.org_id.is_none() => {
            return error_response(Error::InvalidInput(
                "a pull-mirror cannot be configured on a repository with no organization -- \
                 org-less repositories have no admin distinct from any other authenticated caller"
                    .to_string(),
            ));
        }
        Ok(_) => {}
        Err(e) => return error_response(e),
    }

    match state
        .mirrors
        .create_mirror(Uuid::new_v4(), repo_id, MirrorDirection::Pull, &req.remote_url, req.credentials_secret_id.map(SecretId::new))
        .await
    {
        Ok(mirror) => (StatusCode::CREATED, Json(MirrorResponse::from(mirror))).into_response(),
        Err(e) => error_response(e),
    }
}
