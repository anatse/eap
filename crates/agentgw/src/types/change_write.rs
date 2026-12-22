//! Parameters and answers of the change write tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ValidateProposedChangeParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    /// Branch/tag short name or a raw commit sha to validate --
    /// typically the branch `propose_file_change` just created. Empty
    /// means the repository's own default branch.
    #[serde(default)]
    pub r#ref: String,
    /// The container image the validation runs inside. This platform
    /// hosts repositories in any language, so there is no one real
    /// default -- the caller names the toolchain it needs (e.g.
    /// `"docker.io/library/rust:1.83"`).
    pub image: String,
    /// The real command to run after checkout, e.g.
    /// `["cargo", "build"]`.
    pub command: Vec<String>,
    /// Deprecated compatibility field. Kubernetes owns the Job lifetime;
    /// validation waits until the Job reaches a terminal state and does not
    /// turn this caller-provided value into an active deadline.
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// NF-4: optional, caller-supplied provenance metadata recorded onto
    /// this call's own `agent_provenance` row -- see [`ProvenanceMeta`]'s
    /// own doc for why these two (unlike `session_id`) can only ever be
    /// caller-supplied, and are stored as real NULL, not fabricated,
    /// when omitted.
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunRequiredAcceptanceParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    /// Branch/tag short name or a raw commit SHA. The resolved SHA is
    /// recorded and used to load both the specification and task graph.
    #[serde(default)]
    pub r#ref: String,
    pub image: String,
    /// Exact OpenSpec spec path in the selected commit. Supported locations
    /// are the canonical capability spec and a change's capability delta.
    pub spec_path: String,
    pub capability_id: String,
    pub requirement_id: String,
    pub scenario_key: String,
    pub verification_context: String,
    /// Queue physical execution and return its ID without waiting for the Job.
    #[serde(default)]
    pub queue_only: bool,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ValidateProposedChangeOutput {
    pub succeeded: bool,
    /// Execution to poll with get_validation_execution when queued.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<Uuid>,
    /// A real, human-facing summary of how the job ended -- `"completed"`,
    /// `"timed out"`, `"job failed"` -- not just a bare bool.
    pub outcome: String,
    /// Combined stdout/stderr from the validation container, truncated
    /// to a real, bounded size -- not the raw, unbounded k8s log stream.
    pub logs: String,
    /// The immutable risk-policy profile used to construct the validation
    /// Job. This makes the isolation level visible to an agent and to the
    /// resulting `agent/validate` Check Run.
    pub sandbox_profile: String,
    /// Exact immutable commit checked by the validation Job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementation_sha: Option<String>,
    /// Check Run context that identifies the validation evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_context: Option<String>,
    /// Stable commit URL for the bounded validation evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_url: Option<String>,
    /// Repository task selected by the required scenario declaration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// EE-1 correction task 1.1 (REQ-UVE-006): set only when the acceptance
    /// reused the general suite's trusted results — the test identities it
    /// covered and the executions it cites; no Job ran.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub reused_identities: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub source_execution_ids: Vec<uuid::Uuid>,
}

/// NF-23: one file operation inside a `propose_file_change` call.
/// Exactly one of three shapes, chosen explicitly by `delete` rather than
/// inferred from "no content given" (which would make an
/// accidentally-omitted `content` silently become a delete instead of a
/// caller-visible 400):
/// - `delete: true` — this path is removed; `content`/`content_base64`/
///   `mode` must all be absent.
/// - `content` set — a real write, UTF-8 text.
/// - `content_base64` set — a real write, arbitrary bytes (the gap a
///   `String`-only `content` field left: this task's own DoD names it).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FileChangeParam {
    pub path: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    /// `"regular"` (the default when omitted), `"executable"`, or
    /// `"symlink"` — see `git::FileMode`'s own doc. Ignored (must be
    /// absent) when `delete` is `true`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub delete: bool,
    /// Diff mode, the alternative to `content`/`content_base64`: changes
    /// one exact, unique occurrence of `old_string` to `new_string` in
    /// `path`'s own current content at `base_ref` — the caller never
    /// reconstructs the rest of the file. Both fields are required
    /// together; neither may be combined with `content`/`content_base64`/
    /// `delete`. `old_string` must occur exactly once — zero or more than
    /// one occurrence is refused as a real error (see [`file_ops`]), the
    /// same unambiguity contract a local find-and-replace edit already
    /// gives a caller working against its own checkout. Use this for a
    /// small, precise change to a large file; use `content` for a new
    /// file or a wholesale rewrite.
    #[serde(default)]
    pub old_string: Option<String>,
    #[serde(default)]
    pub new_string: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProposeFileChangeParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    /// Branch/tag short name or commit sha to base the change on. Empty
    /// means the repository's own default branch.
    #[serde(default)]
    pub base_ref: String,
    /// The branch this change is committed to. Must not already exist —
    /// this mode creates a fresh branch, and refuses (rather than silently
    /// overwriting) if one by this name is already there, including the
    /// repository's own default branch. Exactly one of `new_branch` and
    /// `update_branch` is given.
    #[serde(default)]
    pub new_branch: String,
    /// `propose-onto-existing-branch` (REQ-PEB-001): instead of a fresh branch,
    /// append the commit to this existing branch (short name), on top of
    /// `expected_old_sha`. Needs `expected_old_sha`; excludes `new_branch` and
    /// `base_ref`. The default branch is refused.
    #[serde(default)]
    pub update_branch: Option<String>,
    /// The tip `update_branch` is expected to be at: the commit is built on it and the
    /// ref moves by compare-and-swap, so a branch that has moved since is refused and
    /// left as it is.
    #[serde(default)]
    pub expected_old_sha: Option<String>,
    /// `propose-onto-existing-branch` (REQ-PEB-003): with `update_branch`, make the commit a merge of the branch
    /// tip and this commit (SHA or ref) that the target of the branch's open merge request already contains. The
    /// platform merges the two itself, and `files` must name exactly the paths that conflict, each resolved by a
    /// write, a delete or a diff. A clean merge takes an empty `files`. Refused with `new_branch`.
    #[serde(default)]
    pub merge_parent: Option<String>,
    /// NF-23: one real commit, atomically covering every entry — either
    /// all of them land in the resulting tree, or (a bad path, a
    /// `git` failure partway through) none do; there is no partially-
    /// applied tree a caller could ever observe.
    pub files: Vec<FileChangeParam>,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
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
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProposeFileChangeOutput {
    pub commit: String,
    pub branch: String,
    /// Only for a merge (`merge_parent`): the resolved second parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_parent: Option<String>,
    /// Only for a merge: the open merge request whose target holds `merge_parent`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_request_id: Option<Uuid>,
    /// Only for a merge: the conflicting paths the caller's `files` resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_paths: Option<Vec<String>>,
    /// Only for a merge: the paths the merge brought in without a resolution (the first 200).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_paths: Option<Vec<String>>,
    /// Only for a merge: how many paths `merged_paths` would hold without the cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_path_count: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ApplyReviewFixParams {
    pub repo_id: Uuid,
    pub merge_request_id: Uuid,
    pub files: Vec<FileChangeParam>,
    pub message: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteBranchParams {
    pub repo_id: Uuid,
    /// The branch's short name (`"agent/claude/some-topic"`, never
    /// `refs/heads/...`) -- the same shape `new_branch` on
    /// `propose_file_change` takes.
    pub branch: String,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    #[serde(default)]
    pub agent_task_id: Option<Uuid>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DeleteBranchOutput {
    pub branch: String,
    /// The commit the branch pointed at just before deletion -- for the
    /// caller's own record, since after this call `branch` no longer
    /// resolves to anything.
    pub deleted_commit: String,
}
