//! Serves git Smart HTTP (clone/fetch/push) by shelling out to `git
//! http-backend` as a CGI subprocess — one process per request, the
//! launch-time transport engine chosen in `ARCHITECTURE.md` §6 ("git
//! binary primary, gitoxide plumbing adopted incrementally"). This module
//! is a faithful CGI bridge: it does not interpret the git protocol
//! itself, it only translates HTTP <-> CGI env vars / stdio.
//!
//! Requires a valid Keycloak-issued JWT (P0-6, `ARCHITECTURE.md` §3.3
//! enterprise auth path) — the *authentication* boundary. Fine-grained
//! *authorization* (which repos/branches this specific caller may reach)
//! is still a Phase 1 concern; this module only proves "some valid
//! identity," not "the right identity for this repo." The path-traversal
//! check below remains sanity, not the access-control boundary.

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
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Handles both GET (`/repo.git/info/refs?service=...`) and POST
/// (`/repo.git/git-upload-pack`, `/repo.git/git-receive-pack`) Smart HTTP
/// requests.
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
    if let Err(e) = state.jwt_verifier.verify(token) {
        tracing::warn!(error = %e, "JWT verification failed on git HTTP route");
        return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
    }

    if path.contains("..") {
        return (StatusCode::BAD_REQUEST, "invalid repository path").into_response();
    }

    let mut cmd = Command::new("git");
    cmd.arg("http-backend");
    cmd.env("GIT_PROJECT_ROOT", &state.repo_root);
    cmd.env("GIT_HTTP_EXPORT_ALL", "1");
    // `git http-backend` refuses git-receive-pack (push) over HTTP unless
    // the repo's own config sets `http.receivepack = true` — a sensible
    // git default. Overridden centrally via GIT_CONFIG_* env vars
    // (propagates to the receive-pack subprocess http-backend spawns)
    // rather than requiring every repo on disk to carry that config —
    // *who* is allowed to push is our own auth layer's job (Phase 1,
    // ARCHITECTURE.md §3.3), not git's. Phase 0 has no auth yet, so
    // anyone reaching this route can push — expected and fine for a
    // local dev spike, tightened once identity exists.
    cmd.env("GIT_CONFIG_COUNT", "1");
    cmd.env("GIT_CONFIG_KEY_0", "http.receivepack");
    cmd.env("GIT_CONFIG_VALUE_0", "true");
    // P0-5: the per-repo `post-receive` hook (installed by repos.rs) reads
    // this to know where to POST ref-update info back to us. Inherited
    // down through receive-pack to the hook subprocess automatically.
    cmd.env(
        "APP_INTERNAL_CALLBACK_URL",
        format!("{}/internal/hooks/post-receive", state.callback_base_url),
    );
    cmd.env("PATH_INFO", format!("/{path}"));
    cmd.env("REQUEST_METHOD", method.as_str());
    cmd.env("QUERY_STRING", uri.query().unwrap_or(""));
    cmd.env("CONTENT_LENGTH", body.len().to_string());
    if let Some(ct) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        cmd.env("CONTENT_TYPE", ct);
    }
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "failed to spawn git http-backend");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to start git http-backend")
                .into_response();
        }
    };

    // Write the request body, then let `stdin` drop out of scope to close
    // the pipe — http-backend reads until EOF (or CONTENT_LENGTH bytes).
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(&body).await {
            tracing::error!(error = %e, "failed to write request body to git http-backend");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to write request body")
                .into_response();
        }
    }

    let output = match child.wait_with_output().await {
        Ok(o) => o,
        Err(e) => {
            tracing::error!(error = %e, "git http-backend process failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "git http-backend process failed")
                .into_response();
        }
    };

    if !output.status.success() {
        // Not necessarily fatal — http-backend can exit non-zero on a
        // well-formed 4xx (e.g. unknown repo) while still writing a valid
        // CGI response to stdout. Log it; let parse_cgi_response decide.
        tracing::warn!(
            status = ?output.status,
            stderr = %String::from_utf8_lossy(&output.stderr),
            "git http-backend exited non-zero"
        );
    }

    parse_cgi_response(&output.stdout)
}

/// Parses a CGI-style response (headers, blank line, body) into an axum
/// `Response`. `git http-backend` emits a `Status:` header for non-200
/// responses; its absence means 200 OK, per the CGI convention.
fn parse_cgi_response(raw: &[u8]) -> Response {
    let separator = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)));

    let Some((split_at, sep_len)) = separator else {
        tracing::error!(
            output_len = raw.len(),
            "git http-backend output had no header/body separator"
        );
        return (StatusCode::INTERNAL_SERVER_ERROR, "malformed CGI response from git http-backend")
            .into_response();
    };

    let header_bytes = &raw[..split_at];
    let body_bytes = raw[split_at + sep_len..].to_vec();

    let mut status = StatusCode::OK;
    let mut header_map = HeaderMap::new();

    for line in header_bytes.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let name = String::from_utf8_lossy(&line[..colon]).trim().to_string();
        let value = String::from_utf8_lossy(&line[colon + 1..]).trim().to_string();

        if name.eq_ignore_ascii_case("status") {
            // "200 OK" / "404 Not Found" — take the leading numeric code.
            if let Some(code) = value
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .and_then(|c| StatusCode::from_u16(c).ok())
            {
                status = code;
            }
            continue; // "Status" is a CGI-ism, not a real HTTP header.
        }

        if let (Ok(header_name), Ok(header_value)) =
            (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(&value))
        {
            header_map.append(header_name, header_value);
        }
    }

    let mut builder = Response::builder().status(status);
    for (name, value) in header_map.iter() {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from(body_bytes))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "failed to build response").into_response())
}
