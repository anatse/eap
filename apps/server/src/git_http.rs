//! Thin axum <-> `git::smart_http` adapter (P1-1). All the actual CGI
//! bridging (spawning `git http-backend`, building its env, parsing its
//! response) lives in `crates/git::smart_http` now — this module only
//! does the auth gate (P0-6), resolving the requested repo (PFIX-2), and
//! the axum `Request`/`Response` <-> `CgiRequest`/`CgiResponse`
//! translation. The auth check stays here, not in `crates/git`, because
//! `git` must never depend on `auth` (`ARCHITECTURE.md` §4.1's forbidden
//! edge).
//!
//! **PFIX-2 (Phase FIX, Finding 4):** Phase 0/P1-1 handed `git
//! http-backend` a flat `GIT_PROJECT_ROOT` and the raw wildcard URL path,
//! letting *git itself* resolve which on-disk directory to serve —
//! `RepositoryStorage` was never actually consulted on this path, even
//! though §3.4 shows a `ForkAwareRepositoryStorage` decorator (P1-8) sitting
//! right here. Now this handler does that resolution itself: split the
//! wildcard path into the human-facing `RepoPath` and the CGI remainder,
//! resolve the path to a `RepoId` via `MetadataRepository`, then to a real
//! on-disk directory via `RepositoryStorage::repo_dir` — *that* directory
//! is what gets handed to `serve_smart_http`, not a raw root + guess.

use crate::state::AppState;
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri,
    },
    response::{IntoResponse, Response},
};
use crate::lease;
use common::RepoPath;
use git::smart_http::{serve_smart_http, CgiRequest, CgiResponse, HookCallbacks};

/// Handles both GET (`/repo.git/info/refs?service=...`) and POST
/// (`/repo.git/git-upload-pack`, `/repo.git/git-receive-pack`) Smart HTTP
/// requests. Fine-grained *authorization* (which repos/branches this
/// specific caller may reach) is still a Phase 1 concern (P1-5); this
/// only proves "some valid identity," not "the right identity for this
/// repo."
pub async fn handler(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Path(path): Path<String>,
    body: Bytes,
) -> Response {
    let Some(token) = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return (StatusCode::UNAUTHORIZED, "missing Bearer token").into_response();
    };
    if let Err(e) = state.identity_provider.verify_token(token).await {
        tracing::warn!(error = %e, "JWT verification failed on git HTTP route");
        return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
    }

    // Every real git-protocol request against a repo carries a `.git/`
    // separator (git itself appends `/info/refs`, `/git-upload-pack`, etc.
    // onto a `...repo.git` remote URL) — split there rather than assuming
    // a single path segment, so a future multi-segment org path
    // (`acme/platform.git/info/refs`, P1-4) already resolves correctly.
    let Some((repo_path_str, remainder)) = path.split_once(".git/") else {
        return (StatusCode::NOT_FOUND, "repository not found").into_response();
    };
    let Ok(repo_path) = RepoPath::new(repo_path_str) else {
        return (StatusCode::NOT_FOUND, "repository not found").into_response();
    };
    // `org_id: None` — the one global, org-less path space until P1-4.
    let repo_id = match state.metadata.resolve_path(repo_path, None).await {
        Ok(id) => id,
        Err(e) => {
            tracing::debug!(error = %e, path = %repo_path_str, "repository not found");
            return (StatusCode::NOT_FOUND, "repository not found").into_response();
        }
    };
    let repo_dir = state.storage.repo_dir(repo_id);

    // PFIX-7: only the operation that actually writes takes the lease.
    // `POST .../git-receive-pack` is the push itself; ref advertisement
    // (`info/refs?service=git-receive-pack`) announces refs but writes
    // nothing, and every upload-pack path is a read. Keeping the lease this
    // narrow is what leaves clone/fetch fully stateless across all nodes.
    let lease = if is_write_operation(&method, remainder) {
        match lease::acquire_waiting(&state.db_pool, repo_id.as_uuid(), lease::PUSH, &state.node_id).await {
            Ok(Some(handle)) => Some(handle),
            Ok(None) => {
                // Another node is mid-push on this repository and did not
                // finish within the wait window. Proceeding without the lease
                // is precisely the concurrent-write case this prevents, so
                // the honest answer is "retry", not "go ahead anyway".
                tracing::warn!(repo_id = %repo_id, "timed out waiting for the repository write lease");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "repository is busy with another push, please retry",
                )
                    .into_response();
            }
            Err(e) => {
                // Postgres is the write path's arbiter (§3.3): if we cannot
                // reach it we cannot know whether another node is writing, so
                // we refuse rather than risk a silent concurrent write. This
                // is the deliberately accepted cost of the model — reads are
                // unaffected.
                tracing::error!(error = %e, repo_id = %repo_id, "failed to claim the repository write lease");
                return (StatusCode::SERVICE_UNAVAILABLE, "cannot claim repository write lease").into_response();
            }
        }
    } else {
        None
    };

    let post_receive_url = format!("{}/internal/hooks/post-receive", state.callback_base_url);
    let ref_txn_url = format!("{}/internal/hooks/reference-transaction", state.callback_base_url);
    let content_type = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    let response = serve_smart_http(
        &repo_dir,
        &HookCallbacks { post_receive: &post_receive_url, reference_transaction: &ref_txn_url },
        CgiRequest {
            method: method.as_str(),
            remainder,
            query: uri.query(),
            content_type,
            body: &body,
        },
    )
    .await;

    // Released on every path out of the push, including a git-level failure —
    // the lease guards the repository, not the outcome. A missed release (this
    // task panicking, the process dying) is covered by the lease's expiry, not
    // by leaving the repository blocked.
    if let Some(handle) = &lease {
        if let Err(e) = lease::release(&state.db_pool, handle).await {
            // The expiry will clear it; log loudly because until then this
            // repository rejects pushes.
            tracing::error!(error = %e, repo_id = %repo_id, "failed to release the repository write lease");
        }
    }

    to_axum_response(response)
}

/// Whether this Smart HTTP request is the one that writes. Only
/// `POST .../git-receive-pack` mutates the repository; `git-upload-pack`
/// (clone/fetch) and `info/refs` (advertisement, either service) are reads.
fn is_write_operation(method: &Method, remainder: &str) -> bool {
    method == Method::POST && remainder.trim_end_matches('/').ends_with("git-receive-pack")
}

fn to_axum_response(response: CgiResponse) -> Response {
    let mut builder = Response::builder().status(response.status);
    for (name, value) in &response.headers {
        if let (Ok(header_name), Ok(header_value)) =
            (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value))
        {
            builder = builder.header(header_name, header_value);
        }
    }
    builder
        .body(Body::from(response.body))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "failed to build response").into_response())
}
