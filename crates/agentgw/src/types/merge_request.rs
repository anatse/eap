//! Parameters and answers of the merge request tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OpenMergeRequestParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    /// Typically the branch `propose_file_change` just created.
    pub source_branch: String,
    /// Empty means the repository's own default branch.
    #[serde(default)]
    pub target_branch: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional immutable review routing hint fixed when the merge request is created.
    #[serde(default)]
    pub change_intent: Option<String>,
    /// **Defaults to `true`** — deliberately stricter than
    /// `POST /repos/{id}/merge-requests`'s own REST default (`false`).
    /// An MR's `is_draft` isn't cosmetic: `MergeRequestRepository::merge`
    /// requires `is_draft = false` at the database level, so an
    /// agent-opened MR left as a draft is *structurally* unmergeable
    /// until a human calls `mark_ready` — the concrete mechanism behind
    /// `ARCHITECTURE.md` §4.13's "propose-not-merge" default for this,
    /// this tool's own first step toward "an agent can open an MR."
    #[serde(default = "default_true")]
    pub is_draft: bool,
    /// NF-4: see [`ValidateProposedChangeParams::model_id`]'s own doc.
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
    /// Optional specification trace. When supplied, both ids must point to
    /// the same adopted task in this repository.
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    #[serde(default)]
    pub agent_task_id: Option<Uuid>,
    /// Stacked pull requests: when set, `target_branch` above is ignored
    /// and computed instead from the referenced merge request's own
    /// `source_branch` -- it must be `open` and, since this tool only
    /// ever creates same-repo MRs, must itself be a same-repo MR (i.e.
    /// its own `target_repo_id == repo_id`, checked via the same
    /// `owned_mr` helper `get_merge_request` already uses) -- deliberately
    /// stricter than the REST route's own `source_repo_id`-only check,
    /// not a bug: a cross-fork parent can't be meaningfully stacked on
    /// from a tool that only ever produces same-repo children.
    #[serde(default)]
    pub stacked_on_mr_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct OpenMergeRequestOutput {
    pub id: Uuid,
    pub is_draft: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateMergeRequestTagsParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
    /// Replaces all tags. An empty list removes every tag.
    pub tags: Vec<String>,
    pub agent_run_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
}

/// `agent-task-orchestration` task 3.2 (design.md, Развилка 9): the
/// split this tool exists for -- an agent may declare its own work
/// *presented* (`mark_ready`), never *accepted* (`merge`, which this
/// gateway does not expose at all; see this module's own top-level doc,
/// "no way to self-merge"). Same trace-carrying shape `open_merge_request`
/// already requires, since this is likewise the first MCP tool to change
/// an *existing* MR's own state, not just read one or create a new one.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MarkReadyParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    #[serde(default)]
    pub agent_task_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MarkReadyOutput {
    pub id: Uuid,
    pub is_draft: bool,
}

/// NF-22: mirrors `apps/server::merge_requests::MergeRequestResponse`
/// field-for-field.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MergeRequestDetail {
    pub id: Uuid,
    pub target_repo_id: Uuid,
    pub target_branch: String,
    pub source_repo_id: Uuid,
    pub source_branch: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub change_intent: Option<String>,
    pub author_subject: String,
    pub status: &'static str,
    pub is_draft: bool,
    pub merge_commit_oid: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub merged_at: Option<chrono::DateTime<chrono::Utc>>,
    pub closed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Flat only -- an agent wanting the parent's own detail calls
    /// `get_merge_request` again; REST's richer nested `stacked_on`/
    /// `children` shape is the human-UI-facing one.
    pub stacked_on_mr_id: Option<Uuid>,
    /// `openspec/changes/mr-mergeability-status`, REQ-CR-001/005. `None`
    /// on every nested reference (this same type doubles as `stacked_on`/
    /// `children` in `GetMergeRequestFeedbackOutput`) -- only the merge
    /// request actually requested pays the real `merge_trees` cost, the
    /// same N+1 boundary REST draws around its own `mergeability` field.
    pub mergeability: Option<MergeabilityInfo>,
}

/// `openspec/changes/mr-mergeability-status`, REQ-CR-001/002/006 --
/// mirrors `apps/server::merge_requests::MergeabilityDecision`
/// field-for-field (see [`AgentGateway::evaluate_mergeability`]'s own doc
/// for why this crate can't call that function directly). `status` is
/// one of `"MERGEABLE"`, `"CONFLICT"`, `"GATE_BLOCKED"`, `"UNKNOWN"` --
/// the same strings REST's `MergeabilityStatus` serializes to.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MergeabilityInfo {
    pub status: &'static str,
    pub conflicting_paths: Vec<String>,
    /// Non-empty only when `status == "GATE_BLOCKED"`.
    pub gate_reasons: Vec<String>,
    /// REQ-UVE-011 (EE-1 task 3.2): the per-obligation explanation of the
    /// same gate decision, mirrored from REST's `MergeabilityDecision` —
    /// the injected server evaluator produces both sides. Typed as JSON
    /// values here because the schema layer (`schemars`) lives on this
    /// crate's side while the canonical type lives in `metadata`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obligations: Vec<serde_json::Value>,
    pub blocked_by_base: Option<BlockedByBaseInfo>,
}

/// Field-for-field mirror of `apps/server::merge_requests::BlockedByBase`
/// -- caught by `mcp_get_merge_request_feedback_reports_the_same_real_conflict_as_rest`
/// (`mr-mergeability-status`, REQ-CR-005) diverging on shape (a bare
/// `blocked_by_base_mr_id` first, before this struct existed) rather than
/// just content.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct BlockedByBaseInfo {
    pub merge_request_id: Uuid,
    pub status: &'static str,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetMergeRequestParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetMergeRequestFeedbackParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MergeGateFeedback {
    pub allowed: bool,
    pub blockers: Vec<String>,
    pub check_state: String,
    pub required_approvals: i32,
    pub approved_approvals: i32,
    pub required_human_approvals: i32,
    pub approved_human_approvals: i32,
    /// `openspec/changes/mr-mergeability-status`, REQ-CR-005: the real,
    /// live-computed status (`"MERGEABLE"` / `"CONFLICT"` / `"UNKNOWN"`),
    /// not a placeholder -- the actual merge transaction still re-checks
    /// live (REQ-CR-004's own race case), so this is "as of this read",
    /// never a promise the merge itself skips its own verification.
    pub merge_conflict_check: &'static str,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetMergeRequestFeedbackOutput {
    pub mr: MergeRequestDetail,
    pub source_tip: String,
    pub stacked_on: Option<MergeRequestDetail>,
    pub children: Vec<MergeRequestDetail>,
    pub reviews: Vec<MrReviewDetail>,
    pub comments: Vec<CommitCommentSummary>,
    pub checks: Vec<CheckRunSummary>,
    pub merge_gate: MergeGateFeedback,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListMrReviewsParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
}

/// NF-22: mirrors `apps/server::merge_requests::MrReviewResponse`
/// field-for-field.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MrReviewDetail {
    pub id: Uuid,
    pub mr_id: Uuid,
    pub reviewer_subject: String,
    pub state: &'static str,
    /// NF-41: recorded, not yet consulted by anything that decides
    /// whether an MR can merge.
    pub author_kind: &'static str,
    pub submitted_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListMrReviewsOutput {
    pub reviews: Vec<MrReviewDetail>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SubmitReviewParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    pub mr_id: Uuid,
    /// `"approved"` or `"changes_requested"` — see `metadata::ReviewState`.
    pub state: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
}

/// CAG task 3.2 (REQ-CAG-006, design D7): the substantive authorization record for lifting
/// one removed/downgraded accepted required scenario.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AuthorizeRequiredScenarioParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
    /// The canonical scenario id (`PROV-SCEN-…` or the allocated token) being lifted.
    pub canonical_scenario_id: String,
    /// `"removed"` or `"downgraded"`.
    pub operation: String,
    /// Why the obligation is being lifted; stored verbatim with the authorization.
    pub rationale: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RequiredScenarioAuthorizationOutput {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
    pub canonical_scenario_id: String,
    pub operation: String,
    /// The pinned candidate SHA the authorization was granted against.
    pub candidate_sha: String,
    /// The pinned target base: a moved base invalidates the grant.
    pub target_base_sha: String,
    /// The pinned target branch name.
    pub target_branch: String,
    /// The pinned accepted baseline (the change's created_from_sha).
    pub baseline_sha: String,
    pub rationale: String,
    pub authorized_by: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetDiffParams {
    pub repo_id: Uuid,
    pub mr_id: Uuid,
}

/// NF-22: mirrors `apps/server::merge_requests::ChangeKindResponse`
/// field-for-field (same reasoning that one's own doc gives for
/// `#[serde(tag = "kind", ...)]` over a bare enum: `Renamed`/`Copied`
/// carry data, the others don't).
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeKindSummary {
    Added,
    Deleted,
    Modified,
    Renamed { from: String, similarity_percent: u8 },
    Copied { from: String, similarity_percent: u8 },
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DiffLineSummary {
    pub kind: &'static str,
    pub content: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DiffHunkSummary {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLineSummary>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct FileChangeSummary {
    pub path: String,
    #[serde(flatten)]
    pub kind: ChangeKindSummary,
    pub old_oid: Option<String>,
    pub new_oid: Option<String>,
    pub is_binary: bool,
    pub hunks: Vec<DiffHunkSummary>,
    /// REQ-OPS-010: this file's own content was left out because
    /// `DiffBudget` was already spent -- `hunks` is empty for the same
    /// reason a binary file's is, so a caller must check this before
    /// treating an empty `hunks` as "no content changes".
    pub truncated: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetDiffOutput {
    pub target_oid: String,
    pub source_oid: String,
    pub files: Vec<FileChangeSummary>,
    /// REQ-OPS-010: at least one file's line content was left out because
    /// `DiffBudget` was already spent -- the file list itself is always
    /// complete. Matches `apps/server`'s own `MrDiffResponse::truncated`,
    /// so REST and MCP callers see the same signal for the same diff --
    /// this task's own named trap was an MCP tool that kept returning a
    /// full diff after REST started truncating.
    pub truncated: bool,
}
