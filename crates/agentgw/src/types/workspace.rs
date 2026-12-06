//! Parameters and answers of the workspace tools.

use crate::*;

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ArchitectureImpactOutput {
    pub architecture_repo_id: Uuid,
    pub architecture_repo: String,
    pub element_id: String,
    pub element_name: String,
    pub path_glob: Option<String>,
    pub evidence: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SubmoduleImpactOutput {
    pub dependent_repo_id: Uuid,
    pub dependent_repo: String,
    pub submodule_path: String,
    pub declared_url: String,
    pub evidence: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct UnresolvedSubmoduleOutput {
    pub dependent_repo_id: Uuid,
    pub dependent_repo: String,
    pub submodule_path: String,
    pub declared_url: String,
    pub reason: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImpactAnalysisOutput {
    pub target_repo_id: Uuid,
    pub target_repo: String,
    pub checked_paths: Vec<String>,
    pub architecture: Vec<ArchitectureImpactOutput>,
    pub submodules: Vec<SubmoduleImpactOutput>,
    pub unresolved_submodules: Vec<UnresolvedSubmoduleOutput>,
}

/// Phase 9/9d-1: the live, read-only status of one repository participating
/// in a System change. The baseline is the immutable snapshot; the current
/// value is resolved from the repository's actual HEAD/default branch at the
/// time of the MCP call.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WorkspaceRepositoryStatusOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub repository_change_status: String,
    pub default_branch: Option<String>,
    pub baseline_sha: Option<String>,
    pub current_sha: Option<String>,
    pub diverged: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetWorkspaceStatusParams {
    pub system_id: Uuid,
    pub slug: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetWorkspaceStatusOutput {
    pub slug: String,
    pub repositories: Vec<WorkspaceRepositoryStatusOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetImpactParams {
    pub repo_id: Uuid,
    /// Optional changed paths. Empty means all declared impact edges.
    #[serde(default)]
    pub path: Vec<String>,
}

/// Phase 9/9d-2: one durable branch identity in a coordinated workspace.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WorkspaceBranchOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub branch_name: String,
    pub baseline_sha: Option<String>,
    pub status: String,
    pub error: Option<String>,
    /// The merge request landing this repository's branch, once
    /// `open_change_set` (task 1.2) has opened one — `None` before that,
    /// and `None` forever for a repository whose branch never got a merge
    /// request attempt. Lives on this row rather than on `repository_change`
    /// because a `repository_change` may have several workspaces created
    /// against it over time; this row's own cardinality (one workspace, one
    /// repository, one merge request) is unambiguous (design.md decision Р2).
    pub merge_request_id: Option<Uuid>,
    /// `PENDING`/`OPENED`/`FAILED` — a separate lifecycle from the branch's
    /// own `status` above, because "branch created, merge request failed" is
    /// a real state (design.md decision Р3) that one shared status could not
    /// express.
    pub mr_status: Option<String>,
    pub mr_error: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateWorkspaceParams {
    pub system_id: Uuid,
    pub slug: String,
    pub workspace_key: String,
    /// Optional System line (`main`, `legacy`, or a full branch ref). Omission follows an owner's confirmed target.
    #[serde(default)]
    pub line_key: Option<String>,
    #[serde(default)]
    pub branch_prefix: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CreateWorkspaceOutput {
    pub workspace_id: Uuid,
    pub system_id: Uuid,
    pub slug: String,
    pub status: String,
    pub repositories: Vec<WorkspaceBranchOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetWorkspaceParams {
    pub workspace_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetWorkspaceOutput {
    pub workspace_id: Uuid,
    pub system_id: Uuid,
    pub slug: String,
    pub workspace_key: String,
    pub branch_prefix: String,
    pub status: String,
    pub repositories: Vec<WorkspaceBranchOutput>,
}

/// Phase 9/9d-3: changed files and tasks routed to each repository branch.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetWorkspaceContextParams {
    pub workspace_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WorkspaceRepositoryContextOutput {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub branch_name: String,
    pub baseline_sha: Option<String>,
    pub current_sha: Option<String>,
    pub status: String,
    pub files: Vec<FileChangeSummary>,
    /// REQ-OPS-010: at least one file in `files` had its line content left
    /// out because `DiffBudget` was already spent -- same top-level signal
    /// `GetDiffOutput::truncated` already carries for a single-repository
    /// diff, so a coordinated workspace's own diff doesn't quietly regress
    /// to unbounded just because it's computed per-repository in a loop.
    pub truncated: bool,
    pub tasks: Vec<AgentTaskOutput>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetWorkspaceContextOutput {
    pub workspace_id: Uuid,
    pub system_id: Uuid,
    pub slug: String,
    pub status: String,
    pub repositories: Vec<WorkspaceRepositoryContextOutput>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CommitWorkspaceChangesOutput {
    pub workspace_id: Uuid,
    pub commit: String,
    pub branch: String,
    pub previous_commit: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CommitWorkspaceChangesParams {
    pub repo_id: Uuid,
    pub workspace_id: Uuid,
    pub agent_run_id: Uuid,
    /// The exact current tip the caller observed. The ref update is a CAS;
    /// stale callers cannot overwrite a correction commit from another
    /// process or agent.
    pub expected_old_sha: String,
    pub files: Vec<FileChangeParam>,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
}
