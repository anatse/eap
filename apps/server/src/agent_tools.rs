//! `GET /agent-tools` (NF-20, `tasks/new_features_plan.md` §3.1) —
//! enumerates every registered MCP tool, over plain REST, for `UI-16`'s
//! own repo/tool/TTL grant picker. Tool enumeration otherwise exists
//! only as the MCP protocol's own `tools/list` behind `/mcp` — not
//! something to build into an admin form — and a hand-maintained
//! frontend array would go stale the moment a tool is added or renamed
//! (14 tools today, `NF-23` adds 6 more): a missing tool in that list is
//! a silent allowlist gap, i.e. a security bug, not a cosmetic one.
//!
//! **Real, not hand-maintained**: `agentgw::AgentGateway::registered_tool_names`
//! reads the same macro-generated `ToolRouter` `rmcp`'s own `tools/list`
//! answers from — see that function's own doc.
//!
//! **Access control: authenticated, not further gated** — same posture
//! `audit::list_audit_events` already documents for the identical
//! reason: tool *names* aren't a resource with an ACL of their own, and
//! there's no platform-wide admin concept to gate on yet.

use crate::authn;
use crate::state::AppState;
use axum::{extract::State, http::HeaderMap, response::IntoResponse, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct AgentToolResponse {
    pub name: String,
    pub description: Option<String>,
    /// The tool's argument JSON Schema (`tools/list`'s `inputSchema`).
    pub input_schema: serde_json::Value,
}

pub async fn list_agent_tools(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    let tools: Vec<AgentToolResponse> = agentgw::AgentGateway::registered_tool_names()
        .into_iter()
        .map(|t| AgentToolResponse { name: t.name, description: t.description, input_schema: t.input_schema })
        .collect();
    Json(tools).into_response()
}
