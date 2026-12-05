//! The reviewer result tool (`managed-mr-ai-review` 1.6): a read-only reviewer run reports its
//! findings for the exact work its task was bound to. Nothing here names a merge request or a
//! generation -- both come from the run's own task, never from the model.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PublishReviewerResultParams {
    pub repo_id: Uuid,
    /// The reviewer (or synthesizer) run publishing. Its task is what binds the result to one
    /// merge request, head SHA and generation.
    pub agent_run_id: Uuid,
    /// The findings text. Empty text is refused; a retry replaces the same result row.
    pub body: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PublishReviewerResultOutput {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
    pub head_sha: String,
    pub generation: i64,
    /// `reviewer` or `synthesis`.
    pub kind: String,
    pub position: i16,
    /// Present for a managed process stage task.
    pub stage: Option<i16>,
    pub body_bytes: usize,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PublishAiReviewEvalResultParams {
    pub repo_id: Uuid,
    pub agent_run_id: Uuid,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PublishAiReviewEvalResultOutput {
    pub eval_run_id: Uuid,
    pub case_id: String,
    pub profile_id: Uuid,
    pub profile_version: i32,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct AiReviewEvalCaseInput {
    pub case_id: String,
    pub profile_role: String,
    pub profile_id: Uuid,
    pub profile_version: i32,
    pub agent_task_id: Uuid,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct CreateAiReviewEvalRunParams {
    pub repo_id: Uuid,
    pub eval_run_id: Uuid,
    pub dataset_version: String,
    pub cases: Vec<AiReviewEvalCaseInput>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CreateAiReviewEvalRunOutput {
    pub id: Uuid,
    pub dataset_version: String,
    pub expected_cases: i32,
    pub profile_versions: serde_json::Value,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetAiReviewEvalRunParams {
    pub repo_id: Uuid,
    pub eval_run_id: Uuid,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct AiReviewEvalCaseOutput {
    pub case_id: String,
    pub profile_role: String,
    pub profile_id: Uuid,
    pub profile_version: i32,
    pub agent_task_id: Uuid,
    pub agent_run_id: Option<Uuid>,
    pub status: String,
    pub result: Option<serde_json::Value>,
    pub usage_receipts: Option<serde_json::Value>,
    pub cost_micros: Option<i64>,
    pub latency_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct GetAiReviewEvalRunOutput {
    pub id: Uuid,
    pub dataset_version: String,
    pub expected_cases: i32,
    pub profile_versions: serde_json::Value,
    pub status: String,
    pub report: Option<serde_json::Value>,
    pub cases: Vec<AiReviewEvalCaseOutput>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct FinishAiReviewEvalRunParams {
    pub repo_id: Uuid,
    pub eval_run_id: Uuid,
    pub report: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FinishAiReviewEvalRunOutput {
    pub id: Uuid,
    pub status: String,
    pub finished_at: String,
}
