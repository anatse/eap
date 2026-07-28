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
use auth::Credentials;
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri,
    },
    response::{IntoResponse, Response},
};
use base64::Engine;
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
    let Some(auth_header) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        // `git`'s http transport (libcurl) never sends Basic credentials —
        // even ones embedded straight in the remote URL — on the *first*
        // request; it only retries with them after a 401 that carries a
        // `WWW-Authenticate` challenge naming a scheme it supports. Without
        // this header a PAT clone would 401 forever, never getting to the
        // point where `decode_basic_auth` even runs. Bearer clients are
        // unaffected: `-c http.extraHeader` sends the header unconditionally
        // on every request, challenge or not.
        return unauthorized("missing Authorization header");
    };
    // Two ways in, one claims shape out (`ARCHITECTURE.md` §3.3): a browser
    // OIDC session shows up here as a Bearer JWT; a git-over-HTTPS client
    // (can't do a browser redirect) sends Basic auth with a PAT as the
    // password (P1-3) — `PlatformIdentityProvider::authenticate` resolves
    // that to the same `Claims` shape `verify_token` produces.
    let auth_result = if let Some(jwt) = auth_header.strip_prefix("Bearer ") {
        state.identity_provider.verify_token(jwt).await
    } else if let Some(basic) = auth_header.strip_prefix("Basic ") {
        match decode_basic_auth(basic) {
            Some((principal, secret)) => state.identity_provider.authenticate(Credentials { principal, secret }).await,
            None => return unauthorized("malformed Basic auth header"),
        }
    } else {
        return unauthorized("unsupported Authorization scheme");
    };
    if let Err(e) = auth_result {
        tracing::warn!(error = %e, "authentication failed on git HTTP route");
        return unauthorized("invalid credentials");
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

/// A 401 that also carries the `WWW-Authenticate` challenge `git`'s http
/// transport needs before it will retry with Basic credentials — see the
/// call site's comment for why this matters for PAT clients specifically.
fn unauthorized(message: &'static str) -> Response {
    (StatusCode::UNAUTHORIZED, [("WWW-Authenticate", "Basic realm=\"git\"")], message).into_response()
}

/// Decodes `Authorization: Basic <base64(username:password)>`. `username`
/// is the Basic-auth *principal* — conventionally free text (git clients
/// commonly send the literal string `git`, or the account name) and never
/// itself checked; `PlatformIdentityProvider::authenticate` only trusts
/// the password half (the PAT itself), matching how every other PAT-over-
/// HTTPS tool (GitHub, GitLab) treats this field.
fn decode_basic_auth(basic: &str) -> Option<(String, String)> {
    let decoded = base64::engine::general_purpose::STANDARD.decode(basic).ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (principal, secret) = decoded.split_once(':')?;
    Some((principal.to_string(), secret.to_string()))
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
