//! Thin axum <-> `git::smart_http` adapter (P1-1). All the actual CGI
//! bridging (spawning `git http-backend`, building its env, parsing its
//! response) lives in `crates/git::smart_http` now — this module only
//! does the auth gate (P0-6) and the axum `Request`/`Response` <->
//! `CgiRequest`/`CgiResponse` translation. The auth check stays here,
//! not in `crates/git`, because `git` must never depend on `auth`
//! (`ARCHITECTURE.md` §4.1's forbidden edge).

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
use git::smart_http::{serve_smart_http, CgiRequest, CgiResponse};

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

    let callback_url = format!("{}/internal/hooks/post-receive", state.callback_base_url);
    let content_type = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    let response = serve_smart_http(
        &state.repo_root,
        &callback_url,
        CgiRequest {
            method: method.as_str(),
            path: &path,
            query: uri.query(),
            content_type,
            body: &body,
        },
    )
    .await;

    to_axum_response(response)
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
