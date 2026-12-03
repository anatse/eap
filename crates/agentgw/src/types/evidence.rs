//! Parameters and answers of the evidence tool.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListEvidenceParams {
    pub repo_id: Uuid,
    /// A commit: the statements whose subject is that commit, whether or not a change is linked.
    #[serde(default)]
    pub sha: Option<String>,
    /// The statements of one change. A statement whose subject is a run (`agent.reported`) is found only this way.
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    /// Only statements of this type, for example `check.completed`.
    #[serde(default)]
    pub predicate_type: Option<String>,
    /// At most this many statements, newest first (default 50, at most 200).
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Mirrors `apps/server::evidence_api::EvidenceResponse` field for field, so REST and MCP give one answer.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct EvidenceItem {
    pub id: Uuid,
    pub digest: String,
    pub subject_kind: String,
    pub subject_ref: String,
    pub predicate_type: String,
    pub predicate: serde_json::Value,
    pub produced_by_kind: String,
    pub produced_by_id: String,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub produced_at: chrono::DateTime<chrono::Utc>,
    /// The questions this statement closes with a yes, each `{"kind": ..., ...}`. Empty for a message that proves nothing, such as `agent.reported`.
    pub satisfies: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListEvidenceOutput {
    pub evidence: Vec<EvidenceItem>,
}
