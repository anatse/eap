//! `McpAuditPublisher` (NF-19, `tasks/new_features_plan.md` §3.2) — the
//! seam that lets a real MCP tool call land in `audit_event`, ridng
//! `NF-18`'s domain-event shape rather than reinventing one.
//!
//! **Not a direct `INSERT INTO audit_event`.** `apps/server::audit`'s own
//! module doc names the one real writer of that table today:
//! `audit::spawn_consumer`, mirroring every message on
//! `events::ALL_DOMAIN_EVENT_TOPICS` onto it, verbatim, no per-type
//! parsing. A tool call that wrote `audit_event` directly would bypass
//! that single writer and the completeness gate built on top of it
//! (`audit`'s own `every_domain_event_topic_produces_an_audit_row` test) —
//! this trait exists so a real MCP tool call publishes a real domain
//! event instead, and gets audit-row coverage the exact same way
//! `MergeRequestOpened`/`ReviewSubmitted`/`CheckRunCompleted` (`NF-18`) do.
//!
//! **Moved here, not left in `apps/server` (same reason as
//! `TaskTrackerConnector`, UI-8d).** `crates/agentgw` is a library crate
//! and `apps/server` is bin-only (no `[lib]` target at all), so `agentgw`
//! cannot depend on it regardless of any lint-deps rule — `events.rs`/
//! `outbox.rs` are private, non-`pub` modules of the `server` binary.
//! `metadata` is the one crate both `agentgw` and `apps/server` already
//! depend on, making it the real, minimal-new-edges home for this trait —
//! the concrete Kafka/outbox-backed implementation stays in `apps/server`
//! (`apps/server::mcp_audit::KafkaMcpAuditPublisher`), constructed in the
//! `/mcp` route's own composition point and handed to `AgentGateway::new`
//! the same way `task_tracker` already is.

use async_trait::async_trait;
use common::{RepoId, Result};

#[async_trait]
pub trait McpAuditPublisher: Send + Sync {
    /// Called once per real MCP tool call that already has a `repo_id` to
    /// key on — mirrors `AgentGateway::record_provenance`'s own
    /// signature almost exactly (`tool` is that call's `action` string,
    /// `resource_ref` the same resource id, `outcome` the same optional
    /// synchronous result), since every one of `record_provenance`'s own
    /// four call sites already has everything this needs. Best-effort:
    /// callers log a failure, never let it fail the tool call itself —
    /// the real action this reports on has already happened by the time
    /// this runs, the same "doesn't undo it" reasoning
    /// `record_provenance` itself documents.
    #[allow(clippy::too_many_arguments)]
    async fn publish_tool_call(&self, repo_id: RepoId, subject: &str, tool: &str, resource_ref: &str, outcome: Option<&str>) -> Result<()>;
}
