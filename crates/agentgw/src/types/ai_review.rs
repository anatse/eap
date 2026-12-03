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
