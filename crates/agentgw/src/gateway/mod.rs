//! The helper methods of `AgentGateway` (not the MCP tools), one file per concern.

mod construct;
mod auth;
mod lookup;
mod merge;
pub use merge::AuthoritativeMergeGate;
mod events;
mod spec_link;
mod run_policy;
mod context;
mod review_context;
mod handoff;
mod compile;
mod validation;
mod external_mcp;
