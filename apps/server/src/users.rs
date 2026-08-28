//! `GET /users` (NF-26) — real Keycloak user lookup, the concrete enabler
//! behind `UI-17`'s real user picker (replacing `RoleBindingsPanel`'s old
//! free-text "Subject (Keycloak sub)" `Input`).
//!
//! **Any authenticated caller may search users** — no per-caller
//! authorization gate beyond a real token, the same posture `GET
//! /agent-tools` (NF-20) already has: this is identity *metadata*, not a
//! capability grant (looking someone up doesn't let you do anything to
//! them), and gating it would make the picker itself unusable for anyone
//! who isn't already an org admin somewhere.

use crate::authn;
use crate::state::AppState;
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct ListUsersQuery {
    /// Keycloak's own fuzzy match across username/email/first/last name.
    /// Absent lists every user — fine at this project's real scale (see
    /// `KeycloakAdminClient::list_users`'s own doc).
    #[serde(default)]
    pub search: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UserResponse {
    /// The stable join key every binding's `subject` is keyed on — this
    /// repo's own Keycloak `sub`, never the username (which can change).
    pub sub: String,
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

impl From<auth::keycloak_admin::KeycloakUser> for UserResponse {
    fn from(u: auth::keycloak_admin::KeycloakUser) -> Self {
        let display_name = match (u.first_name, u.last_name) {
            (Some(first), Some(last)) => Some(format!("{first} {last}")),
            (Some(first), None) => Some(first),
            (None, Some(last)) => Some(last),
            (None, None) => None,
        };
        Self { sub: u.id, username: u.username, email: u.email, display_name }
    }
}

pub async fn list_users(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<ListUsersQuery>) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match state.keycloak.list_users(query.search.as_deref()).await {
        Ok(users) => Json(users.into_iter().map(UserResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "failed to list users from Keycloak");
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "failed to list users").into_response()
        }
    }
}

/// Backlog item 7: `GET /me` — the caller's own identity, read from the
/// token the server already verified (signature, issuer, expiry), not
/// decoded a second time client-side (`web/src/auth.ts` never has, and
/// this route is the honest reason not to start: a client-side decode
/// would show *unverified* claims and duplicate logic `Claims::from_raw`
/// already owns). Reusable later by an agent acting through a grant that
/// wants to ask "who am I."
#[derive(Debug, Serialize)]
pub struct MeResponse {
    /// The stable `sub` -- every binding's `subject` is keyed on this,
    /// never `username` (which can change).
    pub subject: String,
    /// From `preferred_username` -- absent for a service-account/agent
    /// token (`Claims`'s own struct doc). Omitted from the JSON entirely
    /// when absent, not serialized as `null`, so the frontend's "no
    /// username in this token" case can't be confused with "an empty
    /// string."
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// `Claims::display_name()` -- always present (`preferred_username`
    /// when the token carries one, `subject` otherwise).
    pub display_name: String,
    /// From `azp` -- which OAuth client this token was issued to. An
    /// agent-grant-minted token carries the agent-gateway client id here;
    /// a human login's browser session normally does not, which is
    /// exactly the "visibly distinguish an agent from a human" signal
    /// this field exists for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    pub realm_roles: Vec<String>,
}

/// Authentication only, no further authorization check -- any valid
/// token may read its own identity, the same posture `list_users` above
/// already has for identity metadata in general.
pub async fn get_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    Json(MeResponse {
        subject: claims.subject.clone(),
        username: claims.preferred_username.clone(),
        display_name: claims.display_name().to_string(),
        client_id: claims.client_id.clone(),
        realm_roles: claims.realm_roles.clone(),
    })
    .into_response()
}
