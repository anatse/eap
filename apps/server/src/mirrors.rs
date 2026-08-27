//! `mirror_config` admin API (P3-7, `ARCHITECTURE.md` §4.7).
//!
//! | route | requires |
//! |---|---|
//! | `POST /repos/{id}/mirrors` | `admin` on the repo |
//! | `GET /repos/{id}/mirrors` | `admin` on the repo |
//! | `DELETE /repos/{id}/mirrors/{mirror_id}` | `admin` on the repo |
//!
//! `admin`, matching `branch_protection.rs`'s own reasoning: configuring
//! a pull-mirror is a structural change to the repository (an external
//! remote will now write objects/refs into it on a schedule this caller
//! doesn't control moment-to-moment), the same class of decision
//! `Action::Admin` already covers -- and `branch_protection.rs`'s own
//! `list_rules` gates its list route the same way its create route does,
//! the direct precedent followed here for `list_mirrors`/`delete_mirror`
//! too.
//!
//! **UI-6's own real gap, closed here**: `GET` didn't exist at all until
//! now -- `MirrorRepository::list_all_mirrors` (unscoped/global, used by
//! the scheduler) was the only list query, and `POST`'s own response was
//! the only way a caller ever saw a mirror's row, with no way to see it
//! again afterward, let alone its `last_sync_status`/`last_synced_at`
//! (real fields, populated by `mirror_scheduler.rs`, but with no route
//! that ever returned them back out).
//!
//! **NF-33 closes `DELETE`, this module's own previously-deferred gap**
//! — the "detach" half of "import via mirror-then-detach"
//! (`repos::import_repo`): once a mirrored-in repository has fully
//! synced, removing its mirror config turns it into an ordinary,
//! independently-owned repository that no longer takes scheduled
//! updates from the external remote.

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
    /// `"pull"` (default, unchanged from before this field existed — every
    /// pre-existing caller that never sent this field keeps creating pull
    /// mirrors) or `"push"`. Phase 5 (P5-3): push mirrors used to have no
    /// real path to creation at all (`create_mirror` hardcoded `Pull`) —
    /// `mirror_scheduler.rs`'s own doc named this as real future scope,
    /// closed here now that `push_mirror_indexer.rs` exists to actually
    /// drive one.
    #[serde(default)]
    pub direction: MirrorDirectionRequest,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorDirectionRequest {
    #[default]
    Pull,
    Push,
}

impl From<MirrorDirectionRequest> for MirrorDirection {
    fn from(d: MirrorDirectionRequest) -> Self {
        match d {
            MirrorDirectionRequest::Pull => MirrorDirection::Pull,
            MirrorDirectionRequest::Push => MirrorDirection::Push,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MirrorResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub direction: String,
    pub remote_url: String,
    pub credentials_secret_id: Option<Uuid>,
    /// `None` on a mirror the scheduler hasn't attempted yet -- distinct
    /// from a real `"success"`/`"error: ..."` string (`MirrorRepository`'s
    /// own doc on `record_sync_result`), so a UI can tell "never synced"
    /// from "synced and it worked" without guessing from a null timestamp.
    pub last_sync_status: Option<String>,
    pub last_synced_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl From<metadata::MirrorConfig> for MirrorResponse {
    fn from(m: metadata::MirrorConfig) -> Self {
        Self {
            id: m.id,
            repo_id: m.repo_id.as_uuid(),
            direction: m.direction.as_str().to_string(),
            remote_url: m.remote_url,
            credentials_secret_id: m.credentials_secret_id.map(|s| s.as_uuid()),
            last_sync_status: m.last_sync_status,
            last_synced_at: m.last_synced_at,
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
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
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
                "a mirror cannot be configured on a repository with no organization -- \
                 org-less repositories have no admin distinct from any other authenticated caller"
                    .to_string(),
            ));
        }
        Ok(_) => {}
        Err(e) => return error_response(e),
    }

    match state
        .mirrors
        .create_mirror(Uuid::new_v4(), repo_id, req.direction.into(), &req.remote_url, req.credentials_secret_id.map(SecretId::new))
        .await
    {
        Ok(mirror) => (StatusCode::CREATED, Json(MirrorResponse::from(mirror))).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn list_mirrors(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    match state.mirrors.list_mirrors_for_repo(repo_id).await {
        Ok(mirrors) => Json(mirrors.into_iter().map(MirrorResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

/// NF-33's own "detach" — see `MirrorRepository::delete_mirror`'s own
/// doc for what this actually means for a mirror-imported repository.
/// Same `admin`-on-the-repo gate `create_mirror`/`list_mirrors` already
/// require.
pub async fn delete_mirror(State(state): State<AppState>, headers: HeaderMap, Path((id, mirror_id)): Path<(Uuid, Uuid)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    match state.mirrors.delete_mirror(repo_id, mirror_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}
