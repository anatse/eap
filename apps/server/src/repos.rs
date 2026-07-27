//! Repo-creation API (P0-4): `POST /repos` creates a bare repo on disk
//! (via `GitBackend::create_repo`) and a matching metadata row (via
//! `MetadataRepository::create_repository`). As of P1-1, `apps/server`
//! only wires these two trait calls together — the actual git-init +
//! hook-install logic lives in `crates/git`, and the Postgres insert in
//! `crates/metadata`.

use crate::state::AppState;
use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use common::RepoId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateRepoRequest {
    pub slug: String,
}

#[derive(Debug, Serialize)]
pub struct RepoResponse {
    pub id: Uuid,
    pub slug: String,
    pub disk_path: String,
}

pub async fn create_repo(
    State(state): State<AppState>,
    Json(req): Json<CreateRepoRequest>,
) -> impl IntoResponse {
    let repo_id = match RepoId::new(req.slug) {
        Ok(id) => id,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };

    if let Err(e) = state.git_backend.create_repo(repo_id.clone()).await {
        tracing::error!(error = %e, slug = %repo_id, "failed to create repo on disk");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to initialize repository").into_response();
    }

    let disk_path = state.storage.repo_dir(repo_id.clone()).to_string_lossy().to_string();

    // NOTE (known Phase 0 gap, carried forward unchanged by P1-1's
    // extraction): if this insert fails, the bare repo directory created
    // above is left orphaned on disk. Fine for a spike; a real
    // implementation needs either a transactional create (repo row first,
    // dir second, with rollback) or a reconciliation sweep — tracked in
    // the context log, not silently ignored.
    match state.metadata.create_repository(repo_id.clone(), &disk_path).await {
        Ok(repository) => (
            StatusCode::CREATED,
            Json(RepoResponse {
                id: repository.id,
                slug: repository.slug.to_string(),
                disk_path: repository.disk_path,
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, slug = %repo_id, "failed to insert repository row");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to record repository").into_response()
        }
    }
}
