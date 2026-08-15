//! Agent Gateway (Phase 7, 7A; `ARCHITECTURE.md` §4.13/§6:
//! `agentgw/ # MCP server, agent principals & capability tokens`).
//!
//! Exposes a first, real, read-only slice of platform capabilities as
//! typed MCP tools (`rmcp`, the official
//! `modelcontextprotocol/rust-sdk` crate) so an agent consumes them
//! without HTML scraping or a reverse-engineered REST client — the same
//! vision §4.13 names.
//!
//! **Agent identity needs no new auth machinery.** `auth::pat` already
//! supports capability-scoped, short-lived tokens (`expires_at`); the
//! one genuinely new thing is `auth::pat::TokenKind` (Phase 7, 7A's own
//! migration), a `human`/`agent` marker on the token row. An MCP caller
//! authenticates with an ordinary `Authorization: Bearer pat_...` header
//! — [`AgentGateway::authenticate`] resolves it through
//! `auth::pat::verify_with_kind`, then builds `Claims` the exact same
//! way `PlatformIdentityProvider::authenticate` does for every other PAT
//! caller — **no second auth path**, matching this task's own DoD.
//!
//! **Every retrieval path re-applies the real casbin `Authorizer` per
//! resource, not once per request.** `ARCHITECTURE.md` §9 names this
//! phase's own sharpest risk directly: "a semantic/graph index that
//! answers queries without re-applying casbin ACLs will happily surface
//! code across permission boundaries." [`AgentGateway::list_repositories`]
//! is the first tool built against that requirement — it walks every
//! repository and calls `Authorizer::enforce` per one, exactly
//! mirroring `apps/server::repos::list_repos`'s own real ACL-filtered
//! listing (the two now share the same shape, not a shortcut taken only
//! because this is "just an agent tool").
//!
//! **Deliberately does not depend on `axum`.** `rmcp`'s
//! `StreamableHttpService` is a real `tower_service::Service`, which
//! `apps/server` (already an `axum` dependent) mounts directly via
//! `Router::route_service` — this crate only needs `http`'s request-parts
//! type to read the `Authorization` header, not the web framework itself.
//! No dependency on `git`/`storage` either, for this first slice: the one
//! tool built so far only reads repository metadata, not tree/blob
//! content, so it doesn't need `GitBackend` yet. `git`/`storage` remain
//! forbidden-edge-free with respect to this crate in either direction —
//! `agentgw` is a pure downstream consumer of `metadata`, the same shape
//! `ARCHITECTURE.md`'s own forbidden-edges note already commits Phase 7's
//! two new crates to.
//!
//! **Scope of this first slice, named honestly.** One read-only tool
//! (`list_repositories`). No audit-event emission yet (there is no
//! "an MCP tool was called" domain event today — inventing one is real,
//! separate scope, not silently assumed here); no rate-limit or
//! kill-switch yet (nothing to rate-limit or kill until there's a second
//! tool and a real caller); "propose-not-merge" has no write-capable
//! tool yet to enforce it against. All named as follow-up in
//! `tasks/phase-7-context.md`, not claimed done here.

use auth::authz::{Action, Authorizer, Resource};
use auth::Claims;
use metadata::MetadataRepository;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_router, ErrorData as McpError};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The MCP server state — cheap to clone (all `Arc`/pool handles), which
/// matters because `StreamableHttpService`'s `service_factory` clones one
/// per session (see `service` below).
#[derive(Clone)]
pub struct AgentGateway {
    db_pool: PgPool,
    authorizer: Arc<dyn Authorizer>,
    metadata: Arc<dyn MetadataRepository>,
}

impl AgentGateway {
    pub fn new(db_pool: PgPool, authorizer: Arc<dyn Authorizer>, metadata: Arc<dyn MetadataRepository>) -> Self {
        Self { db_pool, authorizer, metadata }
    }

    /// Resolves the caller's identity from the HTTP request's own
    /// `Authorization: Bearer <PAT>` header — the same PAT mechanism
    /// every other HTTPS-facing caller in this platform already uses,
    /// not a second, MCP-specific credential kind. Returns an MCP-shaped
    /// `invalid_request` error (not a bare HTTP 401 — this endpoint
    /// speaks JSON-RPC, so its auth failures are JSON-RPC errors, the
    /// same way every other tool failure is) on a missing header,
    /// malformed scheme, or a token `auth::pat::verify_with_kind` itself
    /// rejects (unknown, revoked, expired, or wrong secret — deliberately
    /// not distinguished here either, mirroring `auth::pat::verify`'s own
    /// "don't hand an attacker a free oracle" reasoning).
    async fn authenticate(&self, parts: &http::request::Parts) -> Result<Claims, McpError> {
        let header = parts
            .headers
            .get(http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| McpError::invalid_request("missing Authorization header", None))?;
        let token = header
            .strip_prefix("Bearer ")
            .ok_or_else(|| McpError::invalid_request("Authorization header must be a Bearer token", None))?;
        let (subject, _kind) = auth::pat::verify_with_kind(&self.db_pool, token)
            .await
            .map_err(|_| McpError::invalid_request("invalid or expired token", None))?;
        Ok(Claims::from_subject(subject))
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct ListRepositoriesParams {}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RepositorySummary {
    pub id: Uuid,
    pub path: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListRepositoriesOutput {
    pub repositories: Vec<RepositorySummary>,
}

#[tool_router(server_handler)]
impl AgentGateway {
    /// Lists every repository the calling identity may read — the exact
    /// ACL-filtered shape `apps/server::repos::list_repos` already
    /// established (list every id, then `Authorizer::enforce` per one,
    /// skip what's denied), reused here rather than re-invented so this
    /// tool inherits that same, already-tested filtering behavior rather
    /// than a second implementation of it that could silently drift.
    #[tool(name = "list_repositories", description = "List repositories the authenticated caller may read")]
    async fn list_repositories(
        &self,
        Parameters(ListRepositoriesParams {}): Parameters<ListRepositoriesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListRepositoriesOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;

        let ids = self
            .metadata
            .list_all_repository_ids()
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list repositories: {e}"), None))?;

        let mut repositories = Vec::new();
        for id in ids {
            if self.authorizer.enforce(&claims, Resource::Repository(id), Action::Read).await.is_err() {
                continue;
            }
            match self.metadata.get_repository(id).await {
                Ok(repo) => repositories.push(RepositorySummary { id: id.as_uuid(), path: repo.path.to_string() }),
                // Same "listed a moment ago, gone since -- skip it, don't
                // fail the whole listing" race `list_repos` itself accepts.
                Err(_) => continue,
            }
        }

        Ok(Json(ListRepositoriesOutput { repositories }))
    }
}

/// Builds the real `tower::Service` `apps/server` mounts at its own MCP
/// route (`/mcp`) via `axum::Router::route_service`. Stateless session
/// management (`LocalSessionManager`, in-memory, per-process) — fine for
/// a first slice with one read-only tool; revisited if/when a real
/// multi-node deployment needs session affinity or a shared session
/// store, not assumed needed now.
pub fn service(gateway: AgentGateway) -> StreamableHttpService<AgentGateway, LocalSessionManager> {
    StreamableHttpService::new(move || Ok(gateway.clone()), Arc::new(LocalSessionManager::default()), StreamableHttpServerConfig::default())
}
