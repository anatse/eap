//! `POST`/`GET`/`DELETE /pats` (P1-3, `P1-T2`; NF-10): mints, lists, and
//! revokes personal access tokens for the caller, so a git-over-HTTPS
//! client that can't do a browser OIDC redirect has something to
//! authenticate with (`git_http.rs`'s Basic-auth branch consumes what
//! `create_pat` creates).
//!
//! **Auth is required here even though `POST /repos` (`repos.rs`) has
//! none.** That's not an inconsistency to copy — `repos.rs`'s missing check
//! is a known, deliberately tracked gap that real authorization (P1-5)
//! closes later. This endpoint mints a credential *as* a specific identity,
//! so an unauthenticated caller minting one is a privilege-escalation bug
//! by construction, not a deferrable gap. There's no global auth gate to
//! inherit (none exists for non-git-protocol routes yet), so the check
//! lives here, explicitly.
//!
//! **Bearer JWT only, on every route in this file** — never a PAT itself,
//! matching `ssh_keys.rs`'s identical restriction on its own routes for
//! the identical reason: a leaked PAT should not be usable to mint,
//! enumerate, or revoke other PATs (including, awkwardly, itself deciding
//! its own siblings' fate). A JWT proves the browser-session identity
//! independently of any PAT that identity has ever minted.
//!
//! **NF-10** adds `GET /pats` (list, `revoked_at` visible — the same
//! "revoked but the API can't say so" gap UI-7 closed for SSH keys,
//! closed here identically) and `DELETE /pats/{id}` (`auth::pat::revoke`
//! existed and was tested since P1-3 but had no route — a leaked token
//! was revocable only by direct SQL). `CreatePatRequest` also gains an
//! optional `kind`, routing to `auth::pat::create_agent` instead of the
//! default human `create`.

use crate::state::AppState;
use crate::agent_run_grant_retention::{get_retention_days, set_retention_days, validate_retention_days};
use axum::{
    extract::{Path, State},
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::RepoId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreatePatRequest {
    pub name: String,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    /// `"human"` (the default when omitted) or `"agent"` — see
    /// `auth::pat::TokenKind::parse`. An unrecognized value is a 400, not
    /// a silent fallback to `human`.
    #[serde(default)]
    pub kind: Option<String>,
    /// NF-20 (`tasks/new_features_plan.md` §3.1): a capability-scoped
    /// agent grant — see `auth::pat::AgentScope`'s own doc for what each
    /// field means (`None`/omitted = no restriction on that axis).
    /// **Only valid alongside `kind: "agent"`** — a `Human` token being
    /// "scoped" isn't this task's concept (`Block I`'s own name is
    /// "Agent scope"), so any of the three present on a human request is
    /// a 400, not silently ignored or silently applied anyway.
    #[serde(default)]
    pub repo_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub path_globs: Option<Vec<String>>,
    #[serde(default)]
    pub tool_allowlist: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct AgentRunRetentionResponse {
    pub retention_days: i32,
}

#[derive(Debug, Deserialize)]
pub struct SetAgentRunRetentionRequest {
    pub retention_days: i32,
}

#[derive(Debug, Serialize)]
pub struct PatResponse {
    pub id: Uuid,
    /// The full `pat_<id>_<secret>` token — shown exactly once. Nothing
    /// that could reconstruct it is persisted (`auth::pat::create`'s doc).
    pub token: String,
}

/// NF-10: one listed PAT — never the token or its hash, see
/// `auth::pat::PatSummary`'s own doc for why that's true by construction,
/// not just by convention here.
#[derive(Debug, Serialize)]
pub struct PatSummaryResponse {
    pub id: Uuid,
    pub name: String,
    pub kind: &'static str,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    /// `None` for an active token — `list_pats` intentionally still
    /// returns revoked ones (`auth::pat::list_for_subject`'s own doc), so
    /// this is the only way a caller can tell them apart.
    pub revoked_at: Option<DateTime<Utc>>,
    /// UI-16: a scoped agent grant's own real scope, surfaced for real —
    /// `null`/omitted on each field means no restriction on that axis,
    /// matching `POST /pats`'s own request-side convention exactly.
    #[serde(default)]
    pub repo_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub path_globs: Option<Vec<String>>,
    #[serde(default)]
    pub tool_allowlist: Option<Vec<String>>,
    /// The durable Agent Run bound to this grant, when present.
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
}

impl From<auth::pat::PatSummary> for PatSummaryResponse {
    fn from(pat: auth::pat::PatSummary) -> Self {
        Self {
            id: pat.id,
            name: pat.name,
            kind: pat.kind.as_str(),
            created_at: pat.created_at,
            expires_at: pat.expires_at,
            revoked_at: pat.revoked_at,
            repo_ids: pat.scope.repo_ids.map(|ids| ids.into_iter().map(|id| id.as_uuid()).collect()),
            path_globs: pat.scope.path_globs,
            tool_allowlist: pat.scope.tool_allowlist,
            agent_run_id: pat.scope.agent_run_id,
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authenticate_caller(state: &AppState, headers: &HeaderMap) -> Result<auth::Claims, Response> {
    let Some(token) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) else {
        return Err((StatusCode::UNAUTHORIZED, "missing Bearer token").into_response());
    };
    state.identity_provider.verify_token(token).await.map_err(|e| {
        tracing::warn!(error = %e, "JWT verification failed on a /pats route");
        (StatusCode::UNAUTHORIZED, "invalid token").into_response()
    })
}

pub async fn create_pat(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<CreatePatRequest>) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let kind = match req.kind.as_deref().map(auth::pat::TokenKind::parse).transpose() {
        Ok(kind) => kind.unwrap_or(auth::pat::TokenKind::Human),
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let scope_requested = req.repo_ids.is_some() || req.path_globs.is_some() || req.tool_allowlist.is_some();
    if scope_requested && kind == auth::pat::TokenKind::Human {
        return (StatusCode::BAD_REQUEST, "repo_ids/path_globs/tool_allowlist are only valid alongside kind: \"agent\"").into_response();
    }
    let mint = match kind {
        auth::pat::TokenKind::Human => auth::pat::create(&state.db_pool, &claims.subject, &req.name, req.expires_at).await,
        auth::pat::TokenKind::Agent if scope_requested => {
            let scope = auth::pat::AgentScope {
                repo_ids: req.repo_ids.map(|ids| ids.into_iter().map(RepoId::new).collect()),
                path_globs: req.path_globs,
                tool_allowlist: req.tool_allowlist,
                agent_run_id: None,
            };
            auth::pat::create_agent_scoped(&state.db_pool, &claims.subject, &req.name, req.expires_at, scope).await
        }
        auth::pat::TokenKind::Agent => auth::pat::create_agent(&state.db_pool, &claims.subject, &req.name, req.expires_at).await,
    };

    match mint {
        Ok(issued) => (StatusCode::CREATED, Json(PatResponse { id: issued.id, token: issued.token })).into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to mint PAT");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to create personal access token").into_response()
        }
    }
}

pub async fn list_pats(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match auth::pat::list_for_subject(&state.db_pool, &claims.subject).await {
        Ok(pats) => Json(pats.into_iter().map(PatSummaryResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to list PATs");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list personal access tokens").into_response()
        }
    }
}

pub async fn get_agent_run_retention(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match get_retention_days(&state.db_pool, &claims.subject).await {
        Ok(retention_days) => Json(AgentRunRetentionResponse { retention_days }).into_response(),
        Err(error) => {
            tracing::error!(%error, subject = %claims.subject, "failed to read Agent Run grant retention setting");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to read Agent Run grant retention setting").into_response()
        }
    }
}

pub async fn set_agent_run_retention(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<SetAgentRunRetentionRequest>,
) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(message) = validate_retention_days(request.retention_days) {
        return (StatusCode::BAD_REQUEST, message).into_response();
    }
    match set_retention_days(&state.db_pool, &claims.subject, request.retention_days).await {
        Ok(retention_days) => Json(AgentRunRetentionResponse { retention_days }).into_response(),
        Err(error) => {
            tracing::error!(%error, subject = %claims.subject, "failed to update Agent Run grant retention setting");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to update Agent Run grant retention setting").into_response()
        }
    }
}

pub async fn revoke_pat(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let run_binding: Option<(Uuid, Uuid)> = match sqlx::query_as(
        "SELECT p.agent_run_id, r.repo_id
         FROM personal_access_token p
         JOIN agent_run r ON r.id = p.agent_run_id
         WHERE p.id = $1 AND p.subject = $2",
    )
    .bind(id)
    .bind(&claims.subject)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(binding) => binding,
        Err(error) => {
            tracing::error!(%error, %id, subject = %claims.subject, "failed to inspect PAT Agent Run binding before revoke");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to inspect personal access token").into_response();
        }
    };
    match auth::pat::revoke(&state.db_pool, id, &claims.subject).await {
        Ok(()) => {
            if let Some((run_id, repo_id)) = run_binding
                && let Err(error) = sqlx::query(
                    "INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, agent_run_id)
                     VALUES ($1, $2, 'human', 'revoke_agent_run_grant', $3, $4)",
                )
                .bind(repo_id)
                .bind(&claims.subject)
                .bind(id.to_string())
                .bind(run_id)
                .execute(&state.db_pool)
                .await
            {
                tracing::warn!(%error, %id, %run_id, "PAT was revoked but Agent Run grant provenance could not be recorded");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(common::Error::NotFound(_)) => (StatusCode::NOT_FOUND, "PAT not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to revoke PAT");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to revoke personal access token").into_response()
        }
    }
}
