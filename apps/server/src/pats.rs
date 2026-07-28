//! `POST /pats` (P1-3, `P1-T2`): mints a personal access token for the
//! caller, so a git-over-HTTPS client that can't do a browser OIDC redirect
//! has something to authenticate with (`git_http.rs`'s Basic-auth branch
//! consumes what this endpoint creates).
//!
//! **Auth is required here even though `POST /repos` (`repos.rs`) has
//! none.** That's not an inconsistency to copy — `repos.rs`'s missing check
//! is a known, deliberately tracked gap that real authorization (P1-5)
//! closes later. This endpoint mints a credential *as* a specific identity,
//! so an unauthenticated caller minting one is a privilege-escalation bug
//! by construction, not a deferrable gap. There's no global auth gate to
//! inherit (none exists for non-git-protocol routes yet), so the check
//! lives here, explicitly.

use crate::state::AppState;
use axum::{
    extract::State,
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreatePatRequest {
    pub name: String,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct PatResponse {
    pub id: Uuid,
    /// The full `pat_<id>_<secret>` token — shown exactly once. Nothing
    /// that could reconstruct it is persisted (`auth::pat::create`'s doc).
    pub token: String,
}

pub async fn create_pat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreatePatRequest>,
) -> impl IntoResponse {
    let Some(token) = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return (StatusCode::UNAUTHORIZED, "missing Bearer token").into_response();
    };
    let claims = match state.identity_provider.verify_token(token).await {
        Ok(claims) => claims,
        Err(e) => {
            tracing::warn!(error = %e, "JWT verification failed on POST /pats");
            return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
        }
    };

    match auth::pat::create(&state.db_pool, &claims.subject, &req.name, req.expires_at).await {
        Ok(issued) => (StatusCode::CREATED, Json(PatResponse { id: issued.id, token: issued.token })).into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to mint PAT");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to create personal access token").into_response()
        }
    }
}
