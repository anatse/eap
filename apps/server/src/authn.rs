//! One authentication gate for every route (P1-5).
//!
//! Before this module, authentication was written out three times with
//! three different shapes: `git_http.rs` accepted Bearer-or-Basic,
//! `pats.rs` accepted Bearer only, and `repos.rs`/`orgs.rs` accepted
//! *anything* (no check at all — the deliberately tracked gap P1-5 closes).
//! Three copies of a security check is three chances for one of them to
//! drift, so the decision logic now lives here and the handlers call it.
//!
//! **Both credential shapes, everywhere** (`ARCHITECTURE.md` §3.3's "one
//! claims format, three ways to get there"): `Authorization: Bearer <jwt>`
//! for browser/API clients that can do an OIDC redirect, and
//! `Authorization: Basic <user:pat>` for clients that can't. Handlers below
//! this line see a `Claims` and never learn which door the caller came
//! through.
//!
//! **`POST /pats` deliberately does not use this** and stays Bearer-only
//! (`pats.rs`): minting a credential *from* a credential would let a leaked
//! PAT extend its own lifetime indefinitely without ever re-touching
//! Keycloak. Every other route accepts both.

use crate::state::AppState;
use auth::{Claims, Credentials};
use axum::{
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine;
use common::Error;

/// Authenticates the caller, or produces the exact HTTP response to return.
///
/// `Err(Response)` rather than an error enum because every caller's failure
/// path is identical (return it) — and because the 401 has to carry a
/// `WWW-Authenticate` header that a plain error type would lose (see
/// [`unauthorized`]).
///
/// **Canonical note on `clippy::result_large_err` for this whole family.**
/// `Result<Claims, Response>` is the deliberate shape of every `authenticate`
/// / `authorize` helper in this codebase (~29 of them, one per route module,
/// e.g. `orgs::authorize`, `branch_protection::authorize`,
/// `agent_tasks::authorize`) and their ~100 call sites: "return either the
/// claims or the ready-to-return HTTP response", so a handler's failure path
/// is always just `?` or `if let Err(response) = ...`. `axum::Response` is
/// large, which is exactly what trips this lint — but boxing it (as one call
/// site briefly did) would add a deref at every one of those ~100 call sites
/// and a heap allocation on every request, to save a couple hundred bytes of
/// stack on what is already a cold path (auth failures are the exception,
/// not the norm). Per `IMPLEMENTATION_PRINCIPLES.md` §4a, that makes this a
/// deliberate design choice, not a lint to silently work around — so it is
/// silenced explicitly, here and at every sibling site, each with a comment
/// pointing back to this one. The genuinely better long-term shape — a small
/// `AuthzRejection` enum implementing `IntoResponse`, so the error is small
/// for real instead of suppressed — is a real refactor of the idiom across
/// every handler and call site, deliberately out of scope for the lint
/// cleanup that added this note; see `tasks/phase-9-context.md`.
#[allow(clippy::result_large_err)]
pub async fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<Claims, Response> {
    authenticate_for_run(state, headers, None).await
}

#[allow(clippy::result_large_err)]
pub(crate) async fn authenticate_for_run(state: &AppState, headers: &HeaderMap, lifecycle_run: Option<uuid::Uuid>) -> Result<Claims, Response> {
    let claims = authenticate_credentials(state, headers).await?;
    if let Some(run_id) = claims.agent_scope.agent_run_id
        && lifecycle_run != Some(run_id)
        && claims.agent_scope.tool_allowlist.as_ref().is_some_and(|tools| tools.iter().any(|tool| tool == "pslc-prepare"))
    {
        if let Err(error) = sqlx::query(
            "INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, agent_run_id, outcome)
             SELECT run.repo_id, run.subject, 'agent', 'pslc_rest_access', attempt.request_id::text, run.id,
                    'error: PSLC agent access is limited to preparation tools and Model Gateway'
               FROM agent_run run JOIN pslc_workflow_attempt attempt ON attempt.agent_run_id = run.id
              WHERE run.id = $1 AND run.subject = $2",
        ).bind(run_id).bind(&claims.subject).execute(&state.db_pool).await
        {
            tracing::error!(%error, %run_id, "failed to record denied PSLC REST access");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response());
        }
        return Err(forbidden(Error::Forbidden("PSLC agent access is limited to preparation tools and Model Gateway".into())));
    }
    if claims.agent_scope.tool_allowlist.as_ref().is_some_and(|tools| {
        tools.iter().any(|tool| tool == "apply_review_fix")
    }) {
        return Err(forbidden(Error::Forbidden("review fix grants are scoped to MCP and Git fetch".into())));
    }
    Ok(claims)
}

#[allow(clippy::result_large_err)]
async fn authenticate_credentials(state: &AppState, headers: &HeaderMap) -> Result<Claims, Response> {
    let Some(header) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return Err(unauthorized("missing Authorization header"));
    };

    let result = if let Some(jwt) = header.strip_prefix("Bearer ") {
        state.identity_provider.verify_token(jwt).await
    } else if let Some(basic) = header.strip_prefix("Basic ") {
        match decode_basic_auth(basic) {
            Some((principal, secret)) => {
                state.identity_provider.authenticate(Credentials { principal, secret }).await
            }
            None => return Err(unauthorized("malformed Basic auth header")),
        }
    } else {
        return Err(unauthorized("unsupported Authorization scheme"));
    };

    result.map_err(|e| {
        tracing::warn!(error = %e, "authentication failed");
        unauthorized("invalid credentials")
    })
}

/// NF-36: `authenticate`'s anonymous-tolerant sibling, for the handful of
/// read routes that also accept `Authorizer::enforce_anonymous`'s one new
/// principal (git clone/fetch, repo browse — see each route's own call
/// site for why it, specifically, gained this). `Ok(None)` only for a
/// request with **no** `Authorization` header at all; a header that is
/// present but malformed or rejected still 401s exactly like
/// `authenticate` does. This is deliberate and load-bearing: a caller who
/// *presented* credentials must never be silently downgraded to
/// "anonymous" just because those credentials didn't check out — that
/// would turn a real authentication failure into a confusing partial
/// success (a private repo would 404/403 instead of the caller learning
/// their token is bad) instead of the clear "your credentials are wrong"
/// `authenticate`'s own contract already gives every other route.
// Deliberate: see `authenticate`'s own note on this idiom, above.
#[allow(clippy::result_large_err)]
pub async fn authenticate_or_anonymous(state: &AppState, headers: &HeaderMap) -> Result<Option<Claims>, Response> {
    if headers.get(AUTHORIZATION).is_none() {
        return Ok(None);
    }
    authenticate(state, headers).await.map(Some)
}

#[allow(clippy::result_large_err)]
pub(crate) async fn authenticate_git_fetch(state: &AppState, headers: &HeaderMap) -> Result<Option<Claims>, Response> {
    if headers.get(AUTHORIZATION).is_none() {
        return Ok(None);
    }
    authenticate_credentials(state, headers).await.map(Some)
}

/// A 401 that also carries the `WWW-Authenticate` challenge `git`'s http
/// transport needs before it will retry with Basic credentials.
///
/// **Load-bearing, found the hard way in P1-3:** libcurl never sends Basic
/// credentials on the *first* request — not even ones embedded directly in
/// the remote URL — and only retries after a 401 naming a scheme it
/// supports. Without this header a PAT clone 401s forever and the
/// credential decoding never even runs.
pub fn unauthorized(message: &'static str) -> Response {
    (StatusCode::UNAUTHORIZED, [("WWW-Authenticate", "Basic realm=\"git\"")], message).into_response()
}

/// Maps an authorization failure to its HTTP response.
///
/// A denial is always the same opaque 403 regardless of *why* — the
/// authorizer's message names the subject and the org path, which is
/// exactly the kind of detail a caller who was just told "no" should not
/// receive. It goes to our logs instead.
pub fn forbidden(e: Error) -> Response {
    match e {
        Error::Forbidden(detail) => {
            tracing::info!(detail = %detail, "authorization denied");
            (StatusCode::FORBIDDEN, "forbidden").into_response()
        }
        // A resource that doesn't exist can't be authorized against; report
        // it as it is rather than as a denial.
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        other => {
            tracing::error!(error = %other, "authorization check failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Decodes `Authorization: Basic <base64(username:password)>`. `username`
/// is the Basic-auth *principal* — conventionally free text (git clients
/// commonly send the literal string `git`, or the account name) and never
/// itself checked; only the password half (the PAT) is, matching how every
/// other PAT-over-HTTPS tool (GitHub, GitLab) treats this field.
/// `pub(crate)` rather than private — `code_index.rs` (task 8d-3) needs
/// to re-derive the presented PAT's own `TokenKind` for provenance
/// (`S-14`), which needs the raw token string this function already
/// extracts, not just the `Credentials` `authenticate` builds from it.
pub(crate) fn decode_basic_auth(basic: &str) -> Option<(String, String)> {
    let decoded = base64::engine::general_purpose::STANDARD.decode(basic).ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (principal, secret) = decoded.split_once(':')?;
    Some((principal.to_string(), secret.to_string()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn basic_auth_decoding_round_trips_and_rejects_garbage() {
        let encoded = base64::engine::general_purpose::STANDARD.encode("git:pat_abc_def");
        assert_eq!(decode_basic_auth(&encoded), Some(("git".to_string(), "pat_abc_def".to_string())));
        // No colon at all: not a credential pair.
        let no_colon = base64::engine::general_purpose::STANDARD.encode("justatoken");
        assert_eq!(decode_basic_auth(&no_colon), None);
        assert_eq!(decode_basic_auth("not base64 at all!"), None);
    }

    /// The 401 must always carry the challenge — see [`unauthorized`]'s doc
    /// for the real bug this prevents.
    #[test]
    fn unauthorized_always_carries_the_www_authenticate_challenge() {
        let response = unauthorized("nope");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers().get("WWW-Authenticate").unwrap(), "Basic realm=\"git\"");
    }

    /// A denial must not echo the authorizer's reasoning back to the
    /// caller — it names the subject and the org path.
    #[test]
    fn a_denial_is_an_opaque_403() {
        let response = forbidden(Error::Forbidden("subject alice may not write at org acme.secret".to_string()));
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
