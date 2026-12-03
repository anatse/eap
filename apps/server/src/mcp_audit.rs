//! `KafkaMcpAuditPublisher` (NF-19) — the real, Postgres/outbox-backed
//! implementation of `metadata::McpAuditPublisher` (see that trait's own
//! doc for why it lives in `crates/metadata` rather than here). Wired
//! into `AgentGateway::new` at the `/mcp` route's own composition point
//! in `main.rs`, the same place `state.task_tracker` already is.
//!
//! Outbox-backed (`outbox::record_event`, `NF-17`), not a direct
//! `producer.send` — the same reasoning `merge_requests::publish_mr_opened`
//! documents: at-least-once, survives a broker hiccup, never the PFIX-4
//! Finding 3 dual-write shape. Every real caller (the four
//! `record_provenance` call sites in `crates/agentgw`) already has a real
//! `repo_id`, so this never has to reach for the "no natural shard key"
//! fallback `PolicyChanged`/`SecretDecrypted` use.

use crate::events::{self, McpToolCall};
use crate::outbox;
use async_trait::async_trait;
use common::{Error, RepoId, Result};
use metadata::McpAuditPublisher;
use sqlx::PgPool;

pub struct KafkaMcpAuditPublisher {
    db_pool: PgPool,
}

impl KafkaMcpAuditPublisher {
    pub fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }
}

#[async_trait]
impl McpAuditPublisher for KafkaMcpAuditPublisher {
    async fn publish_tool_call(&self, repo_id: RepoId, subject: &str, tool: &str, resource_ref: &str, outcome: Option<&str>) -> Result<()> {
        let event = McpToolCall { repo_id: repo_id.to_string(), subject: subject.to_string(), tool: tool.to_string(), resource_ref: resource_ref.to_string(), outcome: outcome.map(str::to_string) };
        let payload = serde_json::to_value(&event).map_err(|e| Error::Other(e.to_string()))?;
        outbox::record_event(&self.db_pool, repo_id.as_uuid(), events::MCP_TOOL_CALL_TOPIC, resource_ref, &payload).await.map_err(|e| Error::Other(e.to_string()))
    }
}
