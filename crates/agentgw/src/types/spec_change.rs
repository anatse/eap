//! Parameters and answers of the spec change tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListSpecChangesParams {
    pub system_id: Uuid,
    #[serde(default)]
    pub line_key: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StartProductProcessExecutionParams {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub process_slug: String,
    pub idempotency_key: String,
    pub session_id: Option<Uuid>,
    pub source_conversation_session_id: Option<Uuid>,
    pub source_sha: Option<String>,
    pub instruction: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListProductProcessExecutionsParams {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExplainChangeReleaseParams {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    /// How many of the last merge requests and commits to return. Defaults to 50, at most 500; the answer names the totals.
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListProductProcessDefinitionsParams {
    pub repo_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProductProcessExecutionCommandParams {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub execution_id: Uuid,
    /// One of `pause`, `resume`, or `cancel`.
    pub action: String,
    pub idempotency_key: String,
    pub expected_revision: i64,
    pub reason: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LinkTaskToProductProcessExecutionParams {
    pub repo_id: Uuid,
    pub task_id: Uuid,
    pub execution_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SpecChangeSummaryOutput {
    pub slug: String,
    pub title: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<chrono::DateTime<chrono::Utc>>,
    pub delta_count: usize,
    pub task_count: usize,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListSpecChangesOutput {
    pub changes: Vec<SpecChangeSummaryOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetSpecChangeParams {
    pub system_id: Uuid,
    pub slug: String,
    #[serde(default)]
    pub line_key: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConfirmSpecChangeTargetParams {
    pub system_id: Uuid,
    pub slug: String,
    pub line_key: String,
    pub reason: String,
    #[serde(default)]
    pub decision: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SpecChangeSnapshotParams {
    pub system_id: Uuid,
    pub slug: String,
    #[serde(default)]
    pub line_key: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SpecChangeDeltaOutput {
    pub capability_key: String,
    pub requirement_key: String,
    pub operation: String,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SpecChangeTaskOutput {
    pub section: Option<String>,
    pub number: Option<String>,
    pub text: String,
    pub done: bool,
    /// Read from `text` by `spec::parse_task_line` -- the same fields the REST
    /// `GET /systems/{id}/spec/changes/{slug}` carries (REQ-SVW-001).
    #[serde(flatten)]
    pub fields: spec::TaskFields,
}

impl From<spec::ChangeTask> for SpecChangeTaskOutput {
    fn from(task: spec::ChangeTask) -> Self {
        Self { section: task.section, number: task.number, text: task.text, done: task.done, fields: task.fields }
    }
}

/// An adopted agent task together with the fields of the `tasks.md` line it
/// was adopted from (absent for a task not adopted from the change's own list).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeTaskOutput {
    #[serde(flatten)]
    pub task: AgentTaskOutput,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<spec::TaskFields>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RepositoryChangeOutput {
    pub id: Uuid,
    pub spec_change_id: Uuid,
    pub repo_id: Uuid,
    pub status: String,
    pub task_count: usize,
    pub completed_task_count: usize,
    pub artifact_count: usize,
    pub verified_artifact_count: usize,
    pub merge_request_count: usize,
    pub merged_merge_request_count: usize,
    pub blockers: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeSnapshotOutput {
    pub spec_change_id: Uuid,
    pub repo_id: Uuid,
    pub base_sha: String,
    pub target_ref: Option<String>,
    pub binding_generation_id: Option<Uuid>,
    pub taken_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetSpecChangeOutput {
    pub slug: String,
    pub title: Option<String>,
    pub proposal: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<chrono::DateTime<chrono::Utc>>,
    pub deltas: Vec<SpecChangeDeltaOutput>,
    pub tasks: Vec<SpecChangeTaskOutput>,
    pub scope: Vec<Uuid>,
    pub repository_changes: Vec<RepositoryChangeOutput>,
    pub snapshots: Vec<ChangeSnapshotOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AdoptSpecChangeParams {
    pub system_id: Uuid,
    pub slug: String,
    pub repo_id: Uuid,
    /// The source commit the caller previewed. When given, it must still be
    /// the current selected source snapshot -- any other value is refused
    /// instead of adopted, so a stale preview can never silently apply
    /// (REQ-MAR-003, design D3).
    pub pinned_commit: Option<String>,
}

/// What adopting one repository would do, before anything is applied:
/// the pinned identity, the DAG diff and the blockers. The tool reads the
/// same shared service the REST `adoption-preview` route does.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PreviewSpecChangeAdoptionParams {
    pub system_id: Uuid,
    pub slug: String,
    pub repo_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptSpecChangeOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub repository_change_status: String,
    pub tasks: Vec<AgentTaskOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EnsureOperationsChangeParams {
    pub repo_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct EnsureOperationsChangeOutput {
    pub repo_id: Uuid,
    /// The standing operations change's id -- pass it as
    /// `repository_change_id` to `create_task` for each ad-hoc work item,
    /// then to `create_agent_run` and the write tools.
    pub repository_change_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListChangeTasksParams {
    pub system_id: Uuid,
    pub slug: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetWorkGraphParams {
    pub system_id: Uuid,
    pub slug: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetChangeSetParams {
    pub system_id: Uuid,
    pub slug: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeSetMemberOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub merge_request_id: Uuid,
    /// `open`, `merged` or `closed`.
    pub merge_request_status: String,
    pub target_branch: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeSetOutstandingOutput {
    pub repo_id: Uuid,
    /// `OPEN` (mergeable, not yet merged), `BLOCKED`, `CLOSED` or `NO_MERGE_REQUEST`.
    pub state: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetChangeSetOutput {
    pub slug: String,
    /// `MERGED`, `PARTIALLY_MERGED`, `READY` or `BLOCKED`, computed from the merge requests and never stored.
    pub readiness: String,
    pub members: Vec<ChangeSetMemberOutput>,
    pub outstanding: Vec<ChangeSetOutstandingOutput>,
    /// Repositories of the change you may not read: left out of `members` and `outstanding`, counted here.
    pub omitted_repositories: usize,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeRepositoryTasksOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub repository_change_status: String,
    pub tasks: Vec<ChangeTaskOutput>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListChangeTasksOutput {
    pub slug: String,
    pub repositories: Vec<ChangeRepositoryTasksOutput>,
}

/// Phase 9e: one immutable, explicitly linked agent action that produced an
/// artifact for a scoped repository change. Nullable artifact references are
/// intentional: a decision or validation action may be traceable without
/// producing a commit or MR.
#[derive(Debug, Serialize, schemars::JsonSchema, sqlx::FromRow)]
pub struct ChangeTraceArtifactOutput {
    pub action: String,
    pub resource_ref: String,
    pub subject: String,
    pub token_kind: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub commit_sha: Option<String>,
    /// The tip an append to an existing branch was built on (`propose-onto-existing-branch`); absent for a write that creates its branch.
    pub previous_commit_sha: Option<String>,
    /// The second parent of a merge made by `propose_file_change` with `merge_parent`; absent for any other write.
    pub merge_parent_sha: Option<String>,
    pub merge_request_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeTraceRepositoryOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub status: String,
    pub tasks: Vec<AgentTaskOutput>,
    pub artifacts: Vec<ChangeTraceArtifactOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetChangeTraceParams {
    pub system_id: Uuid,
    pub slug: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetChangeTraceOutput {
    pub system_id: Uuid,
    pub slug: String,
    pub requirements: Vec<SpecChangeDeltaOutput>,
    /// REQ-SDEL-003: the correction this change declares -- the stable requirements it corrects
    /// and the evidence it owes -- read from its own versioned `change.yaml` and still here after
    /// the change is archived. Absent for a change that declares none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correction: Option<serde_json::Value>,
    /// REQ-SDEL-003: the commit the change's own artifacts were read from; archival does not move it.
    pub source_sha: String,
    pub repositories: Vec<ChangeTraceRepositoryOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EnsureSystemForRepositoryParams {
    pub repo_id: Uuid,
    /// `[A-Za-z0-9_]` only (ltree label charset, no `-`). Defaults to the
    /// repository's own path with every other character replaced by `_`,
    /// suffixed `_spec` -- override this if that default collides with an
    /// existing org slug (the tool surfaces that as a normal error, it
    /// does not silently pick a different one).
    #[serde(default)]
    pub system_slug: Option<String>,
    #[serde(default)]
    pub system_name: Option<String>,
    /// Nest the new System's own org node under an existing organization
    /// you already admin, instead of a disconnected root -- e.g. the same
    /// org your team's other repositories already live under. Requires
    /// `Admin` on this org (checked before anything is created). Omit for
    /// the original behavior (a fresh root org). Has no bearing on where
    /// `repo_id` itself lives -- see this tool's own doc for why a
    /// repository's organization/ACL placement and its System membership
    /// are deliberately independent.
    #[serde(default)]
    pub parent_org_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct EnsureSystemForRepositoryOutput {
    pub system_id: Uuid,
    pub system_slug: String,
    /// `false` when `repo_id` already belonged to a System -- that
    /// System's id is returned instead of creating a second one, the same
    /// "idempotent by the row that already exists" contract
    /// `open_change_set` documents for itself.
    pub created: bool,
    /// The requirement-id rules most likely to trip up the very next
    /// call this response is setting an agent up to make (a real spec
    /// push) -- see [`SPEC_AUTHORING_NOTES`]. Always populated, on both
    /// the freshly-created and the already-existed path, since an agent
    /// discovering an existing System needs this exactly as much as one
    /// that just created it.
    pub authoring_notes: String,
}

/// spec-consolidation REQ-SCN-002: generate a draft change in the System's
/// SPEC repository from a participant's own spec tree. A human action only.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StartSpecConsolidationParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub line_ref: Option<String>,
}

/// spec-export REQ-EXP-001: a one-time slice of the System's specification
/// into a participant repository, for the moment it leaves the System. A
/// human action; the MR is reviewable and is never merged by the platform.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExportSystemSpecParams {
    pub repo_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ExportSystemSpecOutput {
    pub system_id: Uuid,
    pub source_sha: String,
    pub branch: String,
    pub commit: String,
    pub merge_request_id: Uuid,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SpecConsolidationAllocation {
    pub capability_key: String,
    pub from_key: String,
    pub to_key: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct StartSpecConsolidationOutput {
    pub system_id: Uuid,
    pub change_slug: String,
    pub branch: String,
    pub target_ref: String,
    pub local_source_sha: String,
    pub system_source_sha: Option<String>,
    pub commit: String,
    pub merge_request_id: Uuid,
    pub allocations: Vec<SpecConsolidationAllocation>,
    pub added_capabilities: Vec<String>,
    pub added_requirements: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AllocateRequirementIdsParams {
    /// The System to allocate in. Either this or `repo_id`.
    #[serde(default)]
    pub system_id: Option<Uuid>,
    /// Alternatively the repository you work in: its System is looked up, so a run that does
    /// not know the System's id can still take ids from the platform.
    #[serde(default)]
    pub repo_id: Option<Uuid>,
    /// Flat, upper-case, no hyphens (e.g. `REL`) -- see this tool's own
    /// doc for why a multi-segment id's prefix isn't accepted here.
    pub prefix: String,
    /// Defaults to 1; at most 50 per call (`spec::MAX_ALLOCATION_COUNT`).
    #[serde(default)]
    pub count: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AllocateRequirementIdsOutput {
    /// Ready to paste as `<!-- id: REQ-<prefix>-<NNN> -->`, in allocation
    /// order.
    pub ids: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OpenChangeSetParams {
    pub workspace_id: Uuid,
    /// Stack this whole set on top of another coordinated workspace's own
    /// merge requests, one repository at a time. Must belong to the same
    /// System. A repository the base set has no merge request in fails on
    /// its own, without affecting the rest of the set.
    #[serde(default)]
    pub stacked_on_workspace_id: Option<Uuid>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Defaults to `true` for the same reason `open_merge_request` does --
    /// see that tool's own note on propose-not-merge.
    #[serde(default = "default_true")]
    pub is_draft: bool,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct OpenChangeSetOutput {
    pub workspace_id: Uuid,
    pub system_id: Uuid,
    pub slug: String,
    /// `READY` when every repository has an open merge request, `FAILED`
    /// when none does, `PARTIAL` otherwise. Computed on every read from the
    /// per-repository rows below, never stored.
    pub status: String,
    pub repositories: Vec<ChangeSetRepositoryOutput>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangeSetRepositoryOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub branch_name: String,
    pub merge_request_id: Option<Uuid>,
    pub mr_status: Option<String>,
    pub mr_error: Option<String>,
}
