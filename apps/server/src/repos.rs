//! Repo-creation API (P0-4): `POST /repos` creates a bare repo on disk
//! (`RepositoryStorage`, `ARCHITECTURE.md` §4.9) and a matching metadata
//! row in Postgres — the smallest possible slice of `MetadataRepository`
//! (`ARCHITECTURE.md` §3.4), not the full trait.

use crate::state::AppState;
use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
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

/// Only safe, unambiguous slug characters — this is sanity, not the real
/// access-control boundary (that's Phase 1, same as in `git_http.rs`).
fn is_valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub async fn create_repo(
    State(state): State<AppState>,
    Json(req): Json<CreateRepoRequest>,
) -> impl IntoResponse {
    if !is_valid_slug(&req.slug) {
        return (
            StatusCode::BAD_REQUEST,
            "slug must be non-empty and contain only [A-Za-z0-9_-]",
        )
            .into_response();
    }

    let disk_path = state.repo_root.join(format!("{}.git", req.slug));

    let init_status = tokio::process::Command::new("git")
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(&disk_path)
        .status()
        .await;

    match init_status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            tracing::error!(?status, slug = %req.slug, "git init --bare failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to initialize repository")
                .into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to spawn git init --bare");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to spawn git init")
                .into_response();
        }
    }

    let disk_path_str = disk_path.to_string_lossy().to_string();

    // NOTE (known Phase 0 gap, deliberately not fixed here): if this insert
    // fails, the bare repo directory created above is left orphaned on
    // disk. Fine for a spike; a real implementation needs either a
    // transactional create (repo row first, dir second, with rollback) or
    // a reconciliation sweep — tracked in the context log, not silently
    // ignored.
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO repository (slug, disk_path) VALUES ($1, $2) RETURNING id",
    )
    .bind(&req.slug)
    .bind(&disk_path_str)
    .fetch_one(&state.db_pool)
    .await;

    match inserted {
        Ok(id) => (
            StatusCode::CREATED,
            Json(RepoResponse {
                id,
                slug: req.slug,
                disk_path: disk_path_str,
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, slug = %req.slug, "failed to insert repository row");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to record repository").into_response()
        }
    }
}
