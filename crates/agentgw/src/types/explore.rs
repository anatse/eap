//! Parameters and answers of the explore tools.

use crate::*;

/// Checkpoint and publication state for the explore task bound to a run.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetExploreContextParams {
    pub repo_id: Uuid,
    pub agent_run_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetExploreContextOutput {
    pub task_id: Option<Uuid>,
    pub pslc_preparation: bool,
    /// The newest explore loop snapshot in this run's ancestor chain.
    pub resume_checkpoint: Option<serde_json::Value>,
    /// A result already published by this run or one of its ancestors.
    pub published_result: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExploreSourceParam {
    pub tool: String,
    /// `file`, `specification`, `architecture` or `reference`.
    pub kind: String,
    pub reference: String,
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExploreToolTraceParam {
    pub round: u32,
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// How many sources this call actually returned.
    #[serde(default)]
    pub sources: u32,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PublishExploreResultParams {
    pub repo_id: Uuid,
    /// The run publishing. It proves nothing by naming a conversation: the
    /// conversation is looked up from the task this run is answering.
    pub agent_run_id: Uuid,
    pub answer: String,
    /// False when no tool returned any source: the answer is then not backed
    /// by anything and is shown as such.
    pub grounded: bool,
    #[serde(default)]
    pub sources: Vec<ExploreSourceParam>,
    #[serde(default)]
    pub tool_calls: Vec<ExploreToolTraceParam>,
    /// What the model said when it never consulted a tool -- kept for a human
    /// to see, never presented as the answer.
    #[serde(default)]
    pub unverified_model_text: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PublishExploreResultOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    /// Sequences of the events this call is responsible for (a retry returns
    /// the same ones).
    pub sequences: Vec<i64>,
}
