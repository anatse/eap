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

/// Installed into every new bare repo's `hooks/post-receive` (P0-5). A
/// thin forwarder, deliberately — it does not talk to Kafka itself; it
/// POSTs the raw ref-update lines back to *us*, and `hooks::post_receive`
/// (which already holds the `EventProducer`) does the actual publish.
/// Keeps every bit of event-bus logic in Rust, not duplicated into shell.
const POST_RECEIVE_HOOK: &str = r#"#!/bin/sh
# Installed by the platform at repo-creation time (Phase 0, P0-5).
# Forwards ref-update info to our own server, which publishes
# RepositoryUpdated to the event bus (ARCHITECTURE.md §3.3, Hook Dispatcher).
# $APP_INTERNAL_CALLBACK_URL is set by git_http.rs on the http-backend
# subprocess and inherited down through receive-pack to this hook.
#
# NOTE: deliberately does NOT use $GIT_DIR for this — `git http-backend`
# chdir()s into the repo and invokes `receive-pack .`, so GIT_DIR is
# often the literal relative string "." here, not a real path (confirmed
# by a real test failure: basename "." .git" => "." instead of the real
# slug). `pwd` is reliably the actual bare repo directory during hook
# execution, so it's the only value trusted here.
repo_slug=$(basename "$(pwd)" .git)
if [ -n "$APP_INTERNAL_CALLBACK_URL" ]; then
  curl -s -X POST "$APP_INTERNAL_CALLBACK_URL" -H "X-Repo-Slug: $repo_slug" --data-binary @-
fi
"#;

pub(crate) fn install_post_receive_hook(bare_repo_path: &std::path::Path) -> std::io::Result<()> {
    let hook_path = bare_repo_path.join("hooks").join("post-receive");
    std::fs::write(&hook_path, POST_RECEIVE_HOOK)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&hook_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook_path, perms)?;
    }
    Ok(())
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

    if let Err(e) = install_post_receive_hook(&disk_path) {
        tracing::error!(error = %e, slug = %req.slug, "failed to install post-receive hook");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to install post-receive hook")
            .into_response();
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
