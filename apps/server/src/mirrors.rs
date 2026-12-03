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
//! again afterward, let alone its `last_pull_status`/`last_push_status`
//! (real fields, populated by `mirror_scheduler.rs` and the push
//! indexer, but with no route that ever returned them back out).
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
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, RepoId, SecretId};
use metadata::MirrorDirection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct SyncHistoryQuery {
    pub limit: Option<i64>,
}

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
    Both,
}

impl From<MirrorDirectionRequest> for MirrorDirection {
    fn from(d: MirrorDirectionRequest) -> Self {
        match d {
            MirrorDirectionRequest::Pull => MirrorDirection::Pull,
            MirrorDirectionRequest::Push => MirrorDirection::Push,
            MirrorDirectionRequest::Both => MirrorDirection::Both,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ManualSyncRequest {
    pub direction: MirrorDirectionRequest,
}

#[derive(Debug, Serialize)]
pub struct MirrorResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub direction: String,
    pub remote_url: String,
    pub credentials_secret_id: Option<Uuid>,
    /// `None` on a direction the scheduler hasn't attempted yet -- distinct
    /// from a real `"success"`/`"nothing"`/`"error: ..."` string, so a UI can
    /// tell "never synced" from "synced and it worked" without guessing from
    /// a null timestamp. Pull and push are kept apart (REQ-RMR-009).
    pub last_pull_status: Option<String>,
    pub last_pull_synced_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_pull_outcome: Option<String>,
    pub last_push_status: Option<String>,
    pub last_push_synced_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_push_outcome: Option<String>,
}

impl From<metadata::MirrorConfig> for MirrorResponse {
    fn from(m: metadata::MirrorConfig) -> Self {
        Self {
            id: m.id,
            repo_id: m.repo_id.as_uuid(),
            direction: m.direction.as_str().to_string(),
            remote_url: sanitize_remote_url(&m.remote_url),
            credentials_secret_id: m.credentials_secret_id.map(|s| s.as_uuid()),
            last_pull_status: m.last_pull_status,
            last_pull_synced_at: m.last_pull_synced_at,
            last_pull_outcome: m.last_pull_outcome,
            last_push_status: m.last_push_status,
            last_push_synced_at: m.last_push_synced_at,
            last_push_outcome: m.last_push_outcome,
        }
    }
}

pub(crate) fn remote_url_contains_credentials(remote_url: &str) -> bool {
    if let Some((scheme, rest)) = remote_url.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        return authority.rsplit_once('@').is_some_and(|(userinfo, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") || userinfo.contains(':')
        });
    }
    remote_url.split_once('@').is_some_and(|(userinfo, _)| userinfo.contains(':'))
}

fn sanitize_remote_url(remote_url: &str) -> String {
    if let Some((scheme, rest)) = remote_url.split_once("://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if let Some((userinfo, host)) = authority.rsplit_once('@') {
            let safe_authority = if scheme.eq_ignore_ascii_case("ssh") {
                userinfo.split_once(':').map_or(userinfo, |(username, _)| username)
            } else {
                ""
            };
            let prefix = if safe_authority.is_empty() { String::new() } else { format!("{safe_authority}@") };
            return format!("{scheme}://{prefix}{host}{}", &rest[end..]);
        }
    } else if let Some((userinfo, host)) = remote_url.split_once('@')
        && let Some((username, _)) = userinfo.split_once(':')
    {
        return format!("{username}@{host}");
    }
    remote_url.to_owned()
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
    if remote_url_contains_credentials(&req.remote_url) {
        return error_response(Error::InvalidInput("credentials must be stored separately from remote_url".into()));
    }

    // Same reasoning branch_protection.rs's own create_rule already
    // established for this exact repository/org shape: an org-less repo
    // has no `admin` distinct from any other authenticated caller, so a
    // mirror configured here would be one anyone could set up pointing
    // this repository's write path at any remote they choose.
    let repo_org_id = match state.metadata.get_repository(repo_id).await {
        Ok(repository) if repository.org_id.is_none() => {
            return error_response(Error::InvalidInput(
                "a mirror cannot be configured on a repository with no organization -- \
                 org-less repositories have no admin distinct from any other authenticated caller"
                    .to_string(),
            ));
        }
        Ok(repository) => repository.org_id,
        Err(e) => return error_response(e),
    };
    if let Some(credential_id) = req.credentials_secret_id {
        let Some(org_id) = repo_org_id else {
            return error_response(Error::InvalidInput("mirror credentials require an organization-owned repository".into()));
        };
        if let Err(error) = crate::mirror_credentials::require_credential_for_org(&state.db_pool, org_id, credential_id).await {
            return error_response(error);
        }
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

/// REQ-RMR-011: queue one chosen direction for an existing mirror. It never
/// runs the sync inline — the scheduler's own worker claims the same durable
/// work — and the queue row is the idempotency key: two clicks before the run
/// are one piece of work.
pub async fn manual_sync(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mirror_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<ManualSyncRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let mirror = match state.mirrors.list_mirrors_for_repo(repo_id).await {
        Ok(mirrors) => mirrors.into_iter().find(|mirror| mirror.id == mirror_id),
        Err(error) => return error_response(error),
    };
    let Some(mirror) = mirror else {
        return error_response(Error::NotFound("mirror not found".into()));
    };
    let requested = match req.direction {
        MirrorDirectionRequest::Pull => MirrorDirection::Pull,
        MirrorDirectionRequest::Push => MirrorDirection::Push,
        MirrorDirectionRequest::Both => {
            return error_response(Error::InvalidInput("a manual sync must name pull or push, not both".into()));
        }
    };
    let allowed = matches!(
        (mirror.direction, requested),
        (MirrorDirection::Pull, MirrorDirection::Pull) | (MirrorDirection::Push, MirrorDirection::Push) | (MirrorDirection::Both, _)
    );
    if !allowed {
        return error_response(Error::InvalidInput(format!("mirror {mirror_id} is configured for {} only", mirror.direction.as_str())));
    }
    let now = chrono::Utc::now();
    let queued = if requested == MirrorDirection::Pull {
        state.mirrors.enqueue_pull_work(mirror_id, now).await
    } else {
        state.mirrors.enqueue_push_work(mirror_id, now).await.map(|_| ())
    };
    match queued {
        Ok(()) => (StatusCode::ACCEPTED, Json(serde_json::json!({ "mirror_id": mirror_id, "direction": requested.as_str() }))).into_response(),
        Err(error) => error_response(error),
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

pub async fn list_syncs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mirror_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<SyncHistoryQuery>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let exists: Result<bool, sqlx::Error> = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM mirror_config WHERE id = $1 AND repo_id = $2)")
        .bind(mirror_id)
        .bind(id)
        .fetch_one(&state.db_pool)
        .await;
    match exists {
        Ok(false) => return error_response(Error::NotFound("mirror not found".into())),
        Err(error) => {
            tracing::error!(error = %error, mirror_id = %mirror_id, "mirror history lookup failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response();
        }
        Ok(true) => {}
    }
    match crate::mirror_sync_history::list(&state.db_pool, mirror_id, query.limit.unwrap_or(50)).await {
        Ok(attempts) => Json(attempts).into_response(),
        Err(error) => {
            tracing::error!(error = %error, mirror_id = %mirror_id, "mirror history query failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{remote_url_contains_credentials, sanitize_remote_url};

    #[test]
    fn remote_urls_never_return_embedded_passwords() {
        assert!(remote_url_contains_credentials("https://user:secret@example.test/repo.git"));
        assert!(remote_url_contains_credentials("ssh://git:secret@example.test/repo.git"));
        assert!(remote_url_contains_credentials("git:secret@example.test:repo.git"));
        assert_eq!(sanitize_remote_url("https://user:secret@example.test/repo.git"), "https://example.test/repo.git");
        assert_eq!(sanitize_remote_url("ssh://git:secret@example.test/repo.git"), "ssh://git@example.test/repo.git");
        assert_eq!(sanitize_remote_url("git:secret@example.test:repo.git"), "git@example.test:repo.git");
    }
}
