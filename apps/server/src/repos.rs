//! Repo-creation API (P0-4): `POST /repos` creates a bare repo on disk
//! (via `GitBackend::create_repo`) and a matching metadata row (via
//! `MetadataRepository::create_repository`). As of P1-1, `apps/server`
//! only wires these two trait calls together — the actual git-init +
//! hook-install logic lives in `crates/git`, and the Postgres insert in
//! `crates/metadata`.
//!
//! **PFIX-1** (Phase FIX, Finding 2): the identifier a client supplies
//! (`path`) and the identifier `GitBackend`/`RepositoryStorage` actually
//! key on (`RepoId`, now an opaque UUID) are no longer the same value —
//! `RepoId::generate()` mints the stable id here, `MetadataRepository`
//! records the human path alongside it.
//!
//! **P1-5** closes this endpoint's long-tracked "zero auth check" gap.
//! Every caller must now authenticate, and creating a repository *inside an
//! org* requires `admin` on that org node. `org_id: None` still means "the
//! global, org-less path space" and is still open to any authenticated
//! caller — the deliberate, documented unscoped default (see
//! `auth::authz::Decision::AllowedUnscoped`); org-less repos are the only
//! kind that existed before P1-4 and there is no tree above them to carry a
//! binding.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{extract::State, http::{HeaderMap, StatusCode}, response::IntoResponse, Json};
use common::{OrgId, RepoId, RepoPath};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateRepoRequest {
    pub path: String,
    #[serde(default)]
    pub org_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct RepoResponse {
    pub id: Uuid,
    pub path: String,
    pub disk_path: String,
}

pub async fn create_repo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRepoRequest>,
) -> impl IntoResponse {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // Authorize *before* creating anything on disk: a denied request must
    // leave no trace, and `create_repo` below is not transactional.
    if let Some(org_id) = req.org_id {
        if let Err(e) =
            state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Admin).await
        {
            return authn::forbidden(e);
        }
    } else {
        tracing::debug!(subject = %claims.subject, "creating an org-less repository (P1-5 unscoped default)");
    }

    let repo_path = match RepoPath::new(req.path) {
        Ok(path) => path,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let repo_id = RepoId::generate();

    if let Err(e) = state.git_backend.create_repo(repo_id).await {
        tracing::error!(error = %e, repo_id = %repo_id, path = %repo_path, "failed to create repo on disk");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to initialize repository").into_response();
    }

    let disk_path = state.storage.repo_dir(repo_id).to_string_lossy().to_string();

    // NOTE (known Phase 0 gap, carried forward unchanged by P1-1's
    // extraction): if this insert fails, the bare repo directory created
    // above is left orphaned on disk. Fine for a spike; a real
    // implementation needs either a transactional create (repo row first,
    // dir second, with rollback) or a reconciliation sweep — tracked in
    // the context log, not silently ignored.
    match state.metadata.create_repository(repo_id, repo_path.clone(), req.org_id, &disk_path).await {
        Ok(repository) => (
            StatusCode::CREATED,
            Json(RepoResponse {
                id: repository.id.as_uuid(),
                path: repository.path.to_string(),
                disk_path: repository.disk_path,
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, path = %repo_path, "failed to insert repository row");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to record repository").into_response()
        }
    }
}
