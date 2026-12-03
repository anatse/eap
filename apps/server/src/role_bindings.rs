//! `ORG_ROLE_BINDING` admin API (P1-5, `ARCHITECTURE.md` §4.4a) — the way
//! authorization is actually administered, without which the whole engine
//! would only be reachable by writing SQL by hand.
//!
//! | route | requires |
//! |---|---|
//! | `GET /orgs/{id}/role-bindings` | `admin` on the org |
//! | `POST /orgs/{id}/role-bindings` | `grant` on the org |
//! | `DELETE /orgs/{id}/role-bindings/{binding_id}` | `grant` on the org |
//!
//! Listing needs only `admin` (an org admin should be able to see who can
//! do what in their org) while *changing* the list needs `grant`, which
//! only `Owner` carries — the power to grant power is the one that lets a
//! principal escape its own role, so it is deliberately the narrowest.
//!
//! Bindings are **not** editable in place: change a grant by deleting and
//! re-creating it. An `UPDATE` path would need its own authorization story
//! for the before-and-after states, for no capability a delete+create pair
//! doesn't already provide.

use crate::authn;
use crate::orgs::authorize;
use crate::state::AppState;
use auth::authz::Action;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, OrgId};
use metadata::{Effect, Role, RoleBinding};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateRoleBindingRequest {
    /// The identity this grant is about: a Keycloak `sub` (which is also
    /// what a PAT resolves to). Deliberately not a display name — those are
    /// not stable, and P1-2 confirmed against a real token that
    /// `preferred_username` may be absent entirely.
    pub subject: String,
    pub role: String,
    /// `allow` (the default) or `deny`. A `deny` is only ever needed to
    /// override a grant inherited from an ancestor — authorization is
    /// closed by default, so nothing needs denying merely to be withheld.
    #[serde(default)]
    pub effect: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RoleBindingResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    pub org_path: String,
    pub subject: String,
    pub role: String,
    pub effect: String,
}

impl From<RoleBinding> for RoleBindingResponse {
    fn from(b: RoleBinding) -> Self {
        Self {
            id: b.id,
            org_id: b.org_id.as_uuid(),
            org_path: b.org_path,
            subject: b.subject,
            role: b.role.to_string(),
            effect: b.effect.to_string(),
        }
    }
}

pub(crate) fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        // A conflict is a real, actionable answer ("the merge gate blocked
        // this", "the set is not ready"), not an internal failure. Without
        // this arm it fell through to a bare 500 that told the caller
        // nothing -- the same gap `orgs::error_response` carried until it
        // surfaced there too.
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "role-binding API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

pub async fn list_bindings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    let org_id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, org_id, Action::Admin).await {
        return response;
    }
    match state.role_bindings.list_bindings_at(org_id).await {
        Ok(bindings) => {
            Json(bindings.into_iter().map(RoleBindingResponse::from).collect::<Vec<_>>()).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn create_binding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateRoleBindingRequest>,
) -> impl IntoResponse {
    let org_id = OrgId::new(id);
    let claims = match authorize(&state, &headers, org_id, Action::Grant).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let role = match Role::parse(&req.role) {
        Ok(role) => role,
        Err(e) => return error_response(e),
    };
    let effect = match Effect::parse(req.effect.as_deref().unwrap_or("allow")) {
        Ok(effect) => effect,
        Err(e) => return error_response(e),
    };

    match state.role_bindings.create_binding(Uuid::new_v4(), org_id, &req.subject, role, effect).await {
        Ok(binding) => {
            // Worth an INFO line even before the P1-13 audit service exists:
            // this is the event that changes who can do what.
            tracing::info!(
                actor = %claims.subject, org_id = %org_id, subject = %binding.subject,
                role = %binding.role, effect = %binding.effect, "role binding created"
            );
            // P1-6: this node's cache is stale the instant the row commits
            // — invalidate before responding, so a client that immediately
            // acts on the new grant never races its own write.
            crate::policy_relay::notify_policy_changed(
                state.authorizer.as_ref(),
                &state.event_producer,
                &binding.org_path,
            )
            .await;
            (StatusCode::CREATED, Json(RoleBindingResponse::from(binding))).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn delete_binding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, binding_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let org_id = OrgId::new(id);
    let claims = match authorize(&state, &headers, org_id, Action::Grant).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    // The binding id is a global primary key, but `grant` was only checked
    // on *this* org — so confirm the binding actually lives here before
    // deleting it. Without this, an Owner of any org could revoke a binding
    // in any other org just by knowing its id. This lookup also gives us
    // the org's path for the P1-6 invalidation below, at no extra cost.
    let bindings = match state.role_bindings.list_bindings_at(org_id).await {
        Ok(bindings) => bindings,
        Err(e) => return error_response(e),
    };
    let Some(target) = bindings.iter().find(|b| b.id == binding_id) else {
        return (StatusCode::NOT_FOUND, "no such role binding in this organization").into_response();
    };
    let org_path = target.org_path.clone();

    match state.role_bindings.delete_binding(binding_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, org_id = %org_id, binding_id = %binding_id, "role binding deleted");
            crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &org_path)
                .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}
