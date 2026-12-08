//! Parameters and answers of the proposal tools.

use crate::*;

/// One `specs/<capability>/spec.md` of a proposal.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProposalSpecFileParam {
    /// The capability key, a safe path segment (`model-display`).
    pub capability: String,
    pub content: String,
}

/// What an agent submits as the proposal for a conversation
/// (`agent-authored-proposal`, REQ-AAP-001).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SubmitProposalParams {
    pub repo_id: Uuid,
    pub session_id: Uuid,
    /// The submitting run; a run grant may only be used with its own id.
    pub agent_run_id: Uuid,
    /// Idempotency key: a retry with the same key returns the proposal already made.
    pub client_event_id: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default)]
    pub proposal: Option<String>,
    #[serde(default)]
    pub design: Option<String>,
    #[serde(default)]
    pub tasks: Option<String>,
    #[serde(default)]
    pub specs: Option<Vec<ProposalSpecFileParam>>,
    /// The repositories this change's `scope.yaml` declares, in order. Empty
    /// means `repo_id` for a new proposal, and the change's current imported
    /// scope for an amendment of a merged change (so an amendment never
    /// silently narrows a multi-repository change). Each repository must
    /// belong to the same System as `repo_id`; in a scope of several
    /// repositories every `tasks.md` line
    /// must name its repository by path in the parenthesized group
    /// (`...; репозиторий: <repository.path>; ...`). A repair may replace this
    /// list together with its patches.
    #[serde(default)]
    pub repositories: Vec<Uuid>,
    /// D-01 (REQ-SDEL-001): the change's `change.yaml` (`change_class`,
    /// direct requirement refs). Empty means `functional`.
    #[serde(default)]
    pub change_class_yaml: Option<String>,
    /// A bounded repair of the durable candidate returned by a prior `repair` response.
    #[serde(default)]
    pub repair: Option<ProposalRepairParam>,
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    #[serde(default)]
    pub agent_task_id: Option<Uuid>,
    /// A review follow-up only: one reply per open issue of the merge request it revises
    /// (`open_review_remarks` of `get_proposal_context`). The platform posts each reply and marks
    /// the issue `addressed` together with the revision commit.
    #[serde(default)]
    pub review_replies: Vec<ProposalReviewReplyParam>,
}

/// A literal, bounded replacement within one file of the stored candidate.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProposalRepairPatchParam {
    /// `intent`, `proposal`, `design`, `tasks`, or `specs/<capability>/spec.md`.
    pub path: String,
    /// Exact non-empty text that must occur once in the current candidate file.
    pub expected_text: String,
    /// Text replacing that unique occurrence.
    pub replacement_text: String,
}

/// Compare-and-swap repair request. At most eight small literal replacements are accepted.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProposalRepairParam {
    pub expected_candidate_hash: String,
    pub patches: Vec<ProposalRepairPatchParam>,
}

/// The answer to one open review issue: what the revision changed for it, or why it did not.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProposalReviewReplyParam {
    pub comment_id: Uuid,
    pub reply: String,
}

/// An open issue of the review a follow-up run revises the proposal for.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProposalReviewRemark {
    pub comment_id: Uuid,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
}

/// The agent could not write a proposal from what the conversation says
/// (`agent-authored-proposal`, REQ-AAP-005).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RequestProposalInputParams {
    pub repo_id: Uuid,
    pub session_id: Uuid,
    pub agent_run_id: Uuid,
    /// Idempotency key: a retry with the same key returns the request already made.
    pub client_event_id: String,
    /// What is missing, one question each (1..=5).
    pub questions: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RequestProposalInputOutput {
    pub event_id: Uuid,
    pub run_outcome: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProposalProblemOutput {
    pub code: String,
    pub subject: String,
    pub detail: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SubmitProposalOutput {
    /// `created`, `repair` (one more submission is allowed) or `proposal_invalid` (the run is over).
    pub outcome: String,
    pub attempt: i64,
    pub problems: Vec<ProposalProblemOutput>,
    /// Hash of the complete durable candidate that a bounded repair must name.
    pub candidate_hash: Option<String>,
    /// Missing source references. Pin and range are null when the legacy ledger did not retain them.
    pub missing_sources: Vec<ProposalMissingSourceOutput>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub merge_request_id: Option<Uuid>,
    /// The scope this proposal wrote (or will write), in declared order. A
    /// person or agent can see that a multi-repository change declared every
    /// repository instead of discovering it at adoption time.
    pub repositories: Vec<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProposalMissingSourceOutput {
    pub kind: String,
    pub reference: String,
    pub path: Option<String>,
    pub source_sha: Option<String>,
    pub range: Option<String>,
}

/// What a proposal run is asked to write about, found through the run's own task.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetProposalContextParams {
    pub repo_id: Uuid,
    pub agent_run_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProposalContextMessage {
    /// Cite a message as `message:<sequence>`.
    pub sequence: i64,
    pub actor_subject: String,
    pub text: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetProposalContextOutput {
    pub session_id: Uuid,
    pub task_id: Uuid,
    /// What the person asked the agent to write.
    pub instruction: String,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub messages: Vec<ProposalContextMessage>,
    /// The newest proposal loop checkpoint in this run's own recovery chain.
    pub resume_checkpoint: Option<serde_json::Value>,
    /// An already-published proposal for this approved conversation, if one exists.
    pub published_proposal: Option<serde_json::Value>,
    /// A review follow-up only: the merge request's open issues, each to be answered through
    /// `submit_proposal.review_replies`, and the slug to keep for the revision.
    pub open_review_remarks: Vec<ProposalReviewRemark>,
    pub proposal_slug: Option<String>,
    /// The exact open proposal this human request asks to revise. Empty for a first proposal or a review follow-up.
    pub revision_target: Option<ProposalRevisionTargetContext>,
    /// True when the selected target is merged and the request creates a separate amendment MR.
    pub amendment_target: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProposalRevisionTargetContext {
    pub merge_request_id: Uuid,
    pub expected_base_sha: String,
}

/// A person asks an agent to write the proposal for an approved conversation.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RequestProposalParams {
    pub repo_id: Uuid,
    pub session_id: Uuid,
    /// Stable idempotency key reused by the caller when retrying this request.
    pub client_event_id: String,
    pub instruction: String,
    /// Explicit open proposal revision selected by the person. The expected SHA is checked both when
    /// the request is recorded and when the worker publishes the revision.
    #[serde(default)]
    pub revision_target: Option<ProposalRevisionTargetParam>,
    #[serde(default)]
    pub amendment_target: Option<ProposalRevisionTargetParam>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProposalRevisionTargetParam {
    pub merge_request_id: Uuid,
    pub expected_base_sha: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RequestProposalOutput {
    pub task_id: Uuid,
    pub created: bool,
    pub request_mode: String,
}
