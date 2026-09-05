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
//!
//! **Backlog item 8: real server-side paging.** `search` existed end to
//! end since NF-26 but the frontend never actually sent one (it fetched
//! once on mount and filtered client-side), and `first`/`max` were never
//! threaded to Keycloak at all -- together, a caller could only ever see
//! whichever page Keycloak's own default happened to return. `offset`/
//! `limit` fix both: `limit` defaults to [`DEFAULT_LIMIT`], capped at
//! [`MAX_LIMIT`] (a `400` above the cap, never a silent clamp), and the
//! response's `has_more` tells the caller whether to ask for the next
//! page.

use crate::authn;
use crate::state::AppState;
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};

/// Backlog item 8: the default page size when the caller doesn't say --
/// small enough that a picker's first render is fast, large enough that
/// a short list never needs a second round trip.
const DEFAULT_LIMIT: u32 = 20;
/// The hard cap. A caller asking for more than this is refused with a
/// real `400`, not silently handed fewer than it asked for -- the same
/// "never quietly give less than requested" posture a clamp would
/// violate.
const MAX_LIMIT: u32 = 100;

#[derive(Debug, Deserialize)]
pub struct ListUsersQuery {
    /// Keycloak's own fuzzy match across username/email/first/last name.
    /// Absent lists every user — fine at this project's real scale (see
    /// `KeycloakAdminClient::list_users`'s own doc).
    #[serde(default)]
    pub search: Option<String>,
    /// 0-based row offset into the (server-side, Keycloak-ordered)
    /// result set. Absent starts from the first row.
    #[serde(default)]
    pub offset: Option<u32>,
    /// Page size. Absent defaults to [`DEFAULT_LIMIT`]; anything above
    /// [`MAX_LIMIT`] is a `400`, not a silent clamp.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Backlog item 8: the response grew from a bare array to this, so a
/// caller can tell "there is more" without a second request. `has_more`
/// is derived from asking Keycloak for one extra row
/// (`limit + 1` as `max`) and checking whether it came back -- cheaper
/// than a separate call to Keycloak's own `users/count`.
#[derive(Debug, Serialize)]
pub struct ListUsersResponse {
    pub items: Vec<UserResponse>,
    pub has_more: bool,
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

fn keycloak_display_name(user: &auth::keycloak_admin::KeycloakUser) -> String {
    match (&user.first_name, &user.last_name) {
        (Some(first), Some(last)) => format!("{first} {last}"),
        (Some(first), None) => first.clone(),
        (None, Some(last)) => last.clone(),
        (None, None) => user.username.clone(),
    }
}

pub async fn list_users(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<ListUsersQuery>) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return (StatusCode::BAD_REQUEST, format!("limit must be between 1 and {MAX_LIMIT}, got {limit}")).into_response();
    }
    // Ask for one extra row -- its presence alone proves there is a next
    // page, without a second call to Keycloak's own `users/count`.
    match state.keycloak.list_users(query.search.as_deref(), offset, limit + 1).await {
        Ok(mut users) => {
            let has_more = users.len() as u32 > limit;
            users.truncate(limit as usize);
            Json(ListUsersResponse { items: users.into_iter().map(UserResponse::from).collect(), has_more }).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to list users from Keycloak");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list users").into_response()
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
    /// A human-readable name: the token's `preferred_username` when it is
    /// present, otherwise the verified subject's Keycloak username/name when
    /// the server can resolve it, with `subject` as the final fallback.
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

/// Backlog item 1 (tasks/impove_05_09.md), the display-name follow-up:
/// a `personal_access_token.subject` is always minted from a real
/// Keycloak `sub` at the time, but that Keycloak account can be deleted
/// later (no FK enforces otherwise -- `0006-personal-access-token.sql`'s
/// own deliberate choice), permanently orphaning the PAT with a subject
/// `GET /users` will never resolve again. Found live: a real dogfood
/// PAT's own subject 404s against Keycloak's Admin API directly. The
/// PAT's own self-chosen `name` (set once at mint time) is the best
/// remaining source of a human-readable label for exactly that case --
/// this is the frontend's own fallback source once `GET /users` comes up
/// empty for a subject, not a replacement for it (a real Keycloak name
/// always wins when both exist).
///
/// Same posture as `list_users` above: any authenticated caller, no
/// further authorization -- a self-chosen PAT label is identity
/// metadata, not a capability grant, and gating it would make the
/// directory it feeds unusable for anyone who isn't already an org admin
/// somewhere.
#[derive(Debug, Serialize)]
pub struct PatIdentityResponse {
    pub subject: String,
    pub name: String,
}

pub async fn list_pat_identities(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match auth::pat::latest_named_subjects(&state.db_pool).await {
        Ok(pairs) => Json(pairs.into_iter().map(|(subject, name)| PatIdentityResponse { subject, name }).collect::<Vec<_>>()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "failed to list PAT-named subjects");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list PAT identities").into_response()
        }
    }
}

/// Authentication only, no further authorization check -- any valid
/// token may read its own identity, the same posture `list_users` above
/// already has for identity metadata in general.
pub async fn get_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // Some Keycloak client scopes omit `preferred_username` even for a
    // human browser session. Resolve that session's stable `sub` through
    // the server's read-only Admin API so the UI can show `demo` (or a real
    // display name) instead of a UUID. PAT-authenticated identities have no
    // client id and intentionally keep their existing subject fallback.
    let display_name = if claims.client_id.is_some() && claims.preferred_username.is_none() {
        state.keycloak.get_user(&claims.subject).await.map(|user| keycloak_display_name(&user)).unwrap_or_else(|_| claims.display_name().to_string())
    } else {
        claims.display_name().to_string()
    };
    Json(MeResponse {
        subject: claims.subject.clone(),
        username: claims.preferred_username.clone(),
        display_name,
        client_id: claims.client_id.clone(),
        realm_roles: claims.realm_roles.clone(),
    })
    .into_response()
}
