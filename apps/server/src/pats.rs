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

use crate::agent_run_grant_retention::{
    get_retention_days, set_retention_days, validate_retention_days,
};
use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use common::{OrgId, RepoId};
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
    /// REQ-MAR-019: external MCP connections this agent grant pins for a
    /// caller that has no Agent Run. The catalog version travels with the
    /// connection, so a later catalog version never broadens the grant.
    #[serde(default)]
    pub mcp_connections: Option<Vec<auth::pat::McpConnectionGrant>>,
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
    /// REQ-MAR-019: the pinned external MCP connections, surfaced so a
    /// grant's real authority is visible for the rest of its life instead
    /// of only at mint time.
    #[serde(default)]
    pub mcp_connections: Option<Vec<auth::pat::McpConnectionGrant>>,
}

#[derive(Debug, Deserialize)]
pub struct ListPatsQuery {
    /// `all`, `human`, or `agent_run`. The UI's human/agent sources are
    /// classified by persisted token kind;
    /// `agent_run` is retained as the public source name and includes all agent
    /// credentials, both run-bound and short-lived unbound worker tokens.
    #[serde(default = "default_pat_source")]
    pub source: String,
    pub search: Option<String>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

fn default_pat_source() -> String {
    "all".to_string()
}

#[derive(Debug, Serialize, Deserialize)]
struct PatCursor {
    created_at: DateTime<Utc>,
    id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct PatPageResponse {
    pub items: Vec<PatSummaryResponse>,
    pub next_cursor: Option<String>,
}

#[derive(sqlx::FromRow)]
struct PatListingRow {
    id: Uuid,
    name: String,
    kind: String,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    scope_repo_ids: Option<Vec<Uuid>>,
    scope_path_globs: Option<Vec<String>>,
    scope_tool_allowlist: Option<Vec<String>>,
    agent_run_id: Option<Uuid>,
    scope_mcp_connections: Option<serde_json::Value>,
}

impl From<PatListingRow> for PatSummaryResponse {
    fn from(row: PatListingRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            kind: if row.kind == "agent" {
                "agent"
            } else {
                "human"
            },
            created_at: row.created_at,
            expires_at: row.expires_at,
            revoked_at: row.revoked_at,
            repo_ids: row.scope_repo_ids,
            path_globs: row.scope_path_globs,
            tool_allowlist: row.scope_tool_allowlist,
            agent_run_id: row.agent_run_id,
            mcp_connections: row
                .scope_mcp_connections
                .map(serde_json::from_value)
                .transpose()
                .ok()
                .flatten(),
        }
    }
}

fn encode_pat_cursor(cursor: &PatCursor) -> Result<String, serde_json::Error> {
    serde_json::to_vec(cursor).map(|json| URL_SAFE_NO_PAD.encode(json))
}

fn decode_pat_cursor(value: &str) -> Result<PatCursor, ()> {
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| ())?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

async fn fetch_pat_page(
    pool: &sqlx::PgPool,
    subject: &str,
    source: &str,
    search: Option<&str>,
    cursor: Option<&PatCursor>,
    limit: u32,
) -> Result<Vec<PatListingRow>, sqlx::Error> {
    let query = match source {
        "all" => sqlx::query_as::<_, PatListingRow>(
            "SELECT id, name, kind, created_at, expires_at, revoked_at,
                    scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections
             FROM personal_access_token
             WHERE subject = $1
               AND ($2::text IS NULL OR position(lower($2) in lower(name)) > 0)
               AND ($3::timestamptz IS NULL OR (created_at, id) < ($3, $4))
             ORDER BY created_at DESC, id DESC
             LIMIT $5",
        ),
        "human" => sqlx::query_as::<_, PatListingRow>(
            "SELECT id, name, kind, created_at, expires_at, revoked_at,
                    scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections
             FROM personal_access_token
             WHERE subject = $1 AND kind = 'human'
               AND ($2::text IS NULL OR position(lower($2) in lower(name)) > 0)
               AND ($3::timestamptz IS NULL OR (created_at, id) < ($3, $4))
             ORDER BY created_at DESC, id DESC
             LIMIT $5",
        ),
        "agent_run" => sqlx::query_as::<_, PatListingRow>(
            "SELECT id, name, kind, created_at, expires_at, revoked_at,
                    scope_repo_ids, scope_path_globs, scope_tool_allowlist, agent_run_id, scope_mcp_connections
             FROM personal_access_token
             WHERE subject = $1 AND kind = 'agent'
               AND ($2::text IS NULL OR position(lower($2) in lower(name)) > 0)
               AND ($3::timestamptz IS NULL OR (created_at, id) < ($3, $4))
             ORDER BY created_at DESC, id DESC
             LIMIT $5",
        ),
        _ => {
            return Err(sqlx::Error::Protocol(
                "invalid PAT source filter".to_string(),
            ));
        }
    };
    query
        .bind(subject)
        .bind(search)
        .bind(cursor.map(|value| value.created_at))
        .bind(cursor.map(|value| value.id))
        .bind(i64::from(limit) + 1)
        .fetch_all(pool)
        .await
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authenticate_caller(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<auth::Claims, Response> {
    let Some(token) = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return Err((StatusCode::UNAUTHORIZED, "missing Bearer token").into_response());
    };
    state
        .identity_provider
        .verify_token(token)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "JWT verification failed on a /pats route");
            (StatusCode::UNAUTHORIZED, "invalid token").into_response()
        })
}

/// REQ-MAR-019: a grant may only name a connection the caller could already
/// administer, a catalog version that really exists, and tools that version
/// already permits. Validated once here, at issue time — the proxy re-reads
/// the live grant on every call, but it never has to guess what the issuer
/// meant by a missing connection or an unknown version.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
pub(crate) async fn validate_mcp_connection_grants(
    state: &AppState,
    claims: &auth::Claims,
    grants: &[auth::pat::McpConnectionGrant],
) -> Result<(), Response> {
    if grants.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "mcp_connections must not be empty").into_response());
    }
    let mut connections = std::collections::HashSet::new();
    for grant in grants {
        if grant.version < 1 {
            return Err((
                StatusCode::BAD_REQUEST,
                "mcp_connections version must be positive",
            )
                .into_response());
        }
        if grant.tools.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "mcp_connections tools must not be empty",
            )
                .into_response());
        }
        let mut tools = std::collections::HashSet::new();
        if grant
            .tools
            .iter()
            .any(|tool| tool.trim().is_empty() || !tools.insert(tool))
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "mcp_connections tools must be unique non-empty names",
            )
                .into_response());
        }
        if !connections.insert(grant.connection_id) {
            return Err((
                StatusCode::BAD_REQUEST,
                "mcp_connections must name each connection once",
            )
                .into_response());
        }
        let row: Option<(Uuid, serde_json::Value, serde_json::Value)> = sqlx::query_as(
            "SELECT e.org_id, current.body, pinned.body
               FROM catalog_entity e
               JOIN catalog_entity_version current ON current.entity_id = e.id AND current.version = e.current_version
               JOIN catalog_entity_version pinned ON pinned.entity_id = e.id AND pinned.version = $2
              WHERE e.id = $1 AND e.kind = 'mcp_connection'",
        )
        .bind(grant.connection_id)
        .bind(grant.version)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "failed to validate mcp_connections").into_response())?;
        let Some((org_id, current_body, pinned_body)) = row else {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "mcp_connections names connection {} version {}, which does not exist",
                    grant.connection_id, grant.version
                ),
            )
                .into_response());
        };
        if current_body
            .get("deleted")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "mcp_connections names revoked connection {}",
                    grant.connection_id
                ),
            )
                .into_response());
        }
        state
            .authorizer
            .enforce(
                claims,
                Resource::Organization(OrgId::new(org_id)),
                Action::Admin,
            )
            .await
            .map_err(authn::forbidden)?;
        let permitted = pinned_body
            .get("allowed_tools")
            .and_then(serde_json::Value::as_array)
            .map(|allowed| {
                allowed
                    .iter()
                    .filter_map(|tool| tool.get("name").and_then(serde_json::Value::as_str))
                    .collect::<std::collections::HashSet<_>>()
            })
            .unwrap_or_default();
        for tool in &grant.tools {
            if !permitted.contains(tool.as_str()) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "mcp_connections tool {tool} is not permitted by connection {} version {}",
                        grant.connection_id, grant.version
                    ),
                )
                    .into_response());
            }
        }
    }
    Ok(())
}

pub async fn create_pat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreatePatRequest>,
) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let kind = match req
        .kind
        .as_deref()
        .map(auth::pat::TokenKind::parse)
        .transpose()
    {
        Ok(kind) => kind.unwrap_or(auth::pat::TokenKind::Human),
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let scope_requested = req.repo_ids.is_some()
        || req.path_globs.is_some()
        || req.tool_allowlist.is_some()
        || req.mcp_connections.is_some();
    if scope_requested && kind == auth::pat::TokenKind::Human {
        return (
            StatusCode::BAD_REQUEST,
            "repo_ids/path_globs/tool_allowlist/mcp_connections are only valid alongside kind: \"agent\"",
        )
            .into_response();
    }
    if let Some(grants) = &req.mcp_connections
        && let Err(response) = validate_mcp_connection_grants(&state, &claims, grants).await
    {
        return response;
    }
    let mint = match kind {
        auth::pat::TokenKind::Human => {
            auth::pat::create(&state.db_pool, &claims.subject, &req.name, req.expires_at).await
        }
        auth::pat::TokenKind::Agent if scope_requested => {
            let scope = auth::pat::AgentScope {
                repo_ids: req
                    .repo_ids
                    .map(|ids| ids.into_iter().map(RepoId::new).collect()),
                path_globs: req.path_globs,
                tool_allowlist: req.tool_allowlist,
                agent_run_id: None,
                mcp_connections: req.mcp_connections.clone(),
            };
            auth::pat::create_agent_scoped(
                &state.db_pool,
                &claims.subject,
                &req.name,
                req.expires_at,
                scope,
            )
            .await
        }
        auth::pat::TokenKind::Agent => {
            auth::pat::create_agent(&state.db_pool, &claims.subject, &req.name, req.expires_at)
                .await
        }
    };

    match mint {
        Ok(issued) => (
            StatusCode::CREATED,
            Json(PatResponse {
                id: issued.id,
                token: issued.token,
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to mint PAT");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to create personal access token",
            )
                .into_response()
        }
    }
}

pub async fn list_pats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListPatsQuery>,
) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if !matches!(query.source.as_str(), "all" | "human" | "agent_run") {
        return (
            StatusCode::BAD_REQUEST,
            "source must be all, human, or agent_run",
        )
            .into_response();
    }
    let limit = query.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return (StatusCode::BAD_REQUEST, "limit must be between 1 and 100").into_response();
    }
    let search = query
        .search
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if search
        .as_ref()
        .is_some_and(|value| value.chars().count() > 200)
    {
        return (
            StatusCode::BAD_REQUEST,
            "search must be at most 200 characters",
        )
            .into_response();
    }
    let cursor = match query.cursor.as_deref().map(decode_pat_cursor).transpose() {
        Ok(cursor) => cursor,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid cursor").into_response(),
    };
    let result = fetch_pat_page(
        &state.db_pool,
        &claims.subject,
        &query.source,
        search.as_deref(),
        cursor.as_ref(),
        limit,
    )
    .await;
    match result {
        Ok(mut pats) => {
            let has_more = pats.len() > limit as usize;
            if has_more {
                pats.truncate(limit as usize);
            }
            let next_cursor = if has_more {
                pats.last().and_then(|pat| {
                    encode_pat_cursor(&PatCursor {
                        created_at: pat.created_at,
                        id: pat.id,
                    })
                    .ok()
                })
            } else {
                None
            };
            Json(PatPageResponse {
                items: pats.into_iter().map(PatSummaryResponse::from).collect(),
                next_cursor,
            })
            .into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to list PATs");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to list personal access tokens",
            )
                .into_response()
        }
    }
}

pub async fn get_agent_run_retention(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match get_retention_days(&state.db_pool, &claims.subject).await {
        Ok(retention_days) => Json(AgentRunRetentionResponse { retention_days }).into_response(),
        Err(error) => {
            tracing::error!(%error, subject = %claims.subject, "failed to read Agent Run grant retention setting");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to read Agent Run grant retention setting",
            )
                .into_response()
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
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to update Agent Run grant retention setting",
            )
                .into_response()
        }
    }
}

pub async fn revoke_pat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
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
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to inspect personal access token",
            )
                .into_response();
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
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to revoke personal access token",
            )
                .into_response()
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod pagination_tests {
    use super::*;

    #[tokio::test]
    async fn source_search_and_cursor_are_applied_in_postgres_without_gaps_or_duplicates() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("pat-list-{}", Uuid::new_v4());
        let other_subject = format!("pat-list-other-{}", Uuid::new_v4());
        let first = auth::pat::create(&pool, &subject, "Needle Alpha", None)
            .await
            .unwrap();
        let second = auth::pat::create(&pool, &subject, "Beta", None)
            .await
            .unwrap();
        let third = auth::pat::create(&pool, &subject, "Gamma", None)
            .await
            .unwrap();
        let outsider = auth::pat::create(&pool, &other_subject, "Needle outsider", None)
            .await
            .unwrap();

        let repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("pat-list-{}", Uuid::new_v4()))
            .bind("/tmp/pat-list-test")
            .execute(&pool)
            .await
            .unwrap();
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness) VALUES ($1, $2, $3, 'human', 'test')")
            .bind(run_id)
            .bind(repo_id)
            .bind(&subject)
            .execute(&pool)
            .await
            .unwrap();
        let run_grant = auth::pat::create_agent_scoped_for_run(
            &pool,
            &subject,
            "Run Grant",
            None,
            auth::pat::AgentScope::default(),
            run_id,
        )
        .await
        .unwrap();
        // Reproduce the real mix on a busy owner account: many short-lived,
        // unbound agent credentials (such as validate_proposed_change's Job
        // PAT) are newer than the owner's human credentials and are revoked.
        // They must not fill the first page of the Personal credentials tab.
        let mut ephemeral_agent_grants = Vec::new();
        for index in 0..26 {
            ephemeral_agent_grants.push(
                auth::pat::create_agent_scoped(
                    &pool,
                    &subject,
                    &format!("validate_proposed_change (ephemeral) {index}"),
                    None,
                    auth::pat::AgentScope::default(),
                )
                .await
                .unwrap(),
            );
        }
        for grant in &ephemeral_agent_grants {
            auth::pat::revoke(&pool, grant.id, &subject).await.unwrap();
        }
        let mut ordered_ids = vec![first.id, second.id, third.id, run_grant.id];
        ordered_ids.extend(ephemeral_agent_grants.iter().map(|grant| grant.id));
        sqlx::query("UPDATE personal_access_token SET created_at = CASE id WHEN $1 THEN now() - interval '4 seconds' WHEN $2 THEN now() - interval '3 seconds' WHEN $3 THEN now() - interval '2 seconds' WHEN $4 THEN now() - interval '1 second' ELSE now() + interval '1 second' END WHERE id = ANY($5)")
            .bind(first.id)
            .bind(second.id)
            .bind(third.id)
            .bind(run_grant.id)
            .bind(ordered_ids)
            .execute(&pool)
            .await
            .unwrap();

        let human = fetch_pat_page(&pool, &subject, "human", None, None, 25)
            .await
            .unwrap();
        assert_eq!(human.len(), 3);
        assert!(human.iter().all(|pat| pat.kind == "human"));
        assert!(human.iter().any(|pat| pat.id == first.id));
        assert!(human.iter().any(|pat| pat.id == second.id));
        assert!(human.iter().any(|pat| pat.id == third.id));
        let agent_grants = fetch_pat_page(&pool, &subject, "agent_run", None, None, 30)
            .await
            .unwrap();
        assert_eq!(agent_grants.len(), 27);
        assert!(agent_grants.iter().all(|pat| pat.kind == "agent"));
        assert!(agent_grants.iter().any(|pat| pat.id == run_grant.id));
        assert!(
            ephemeral_agent_grants
                .iter()
                .all(|grant| agent_grants.iter().any(|pat| pat.id == grant.id))
        );
        let matching = fetch_pat_page(&pool, &subject, "all", Some("nEeDlE"), None, 10)
            .await
            .unwrap();
        assert_eq!(
            matching.iter().map(|pat| pat.id).collect::<Vec<_>>(),
            vec![first.id]
        );

        let mut page_one = fetch_pat_page(&pool, &subject, "human", None, None, 2)
            .await
            .unwrap();
        assert_eq!(
            page_one.len(),
            3,
            "fetches one lookahead row to determine whether another page exists"
        );
        page_one.truncate(2);
        let cursor = PatCursor {
            created_at: page_one[1].created_at,
            id: page_one[1].id,
        };
        let page_two = fetch_pat_page(&pool, &subject, "human", None, Some(&cursor), 2)
            .await
            .unwrap();
        assert_eq!(page_two.len(), 1);
        assert_ne!(page_one[0].id, page_one[1].id);
        assert!(!page_one.iter().any(|pat| pat.id == page_two[0].id));
        assert!(!page_one.iter().any(|pat| pat.id == outsider.id));
    }
}
