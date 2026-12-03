//! Parameters and answers of the task tools.

use crate::*;

/// Backlog item 9: a flat, repo-scoped task queue -- see
/// `metadata::agent_task`'s own module doc for the full state-machine
/// contract (`open -> in_progress -> {done, cancelled}`, plus
/// `in_progress -> open`). Shared by every tool below that returns or
/// accepts a task; `priority`/`status` are plain strings (not a
/// schemars-mapped Rust enum) so the JSON schema a client sees spells
/// out the allowed values in its own doc text rather than an opaque
/// `$ref`, matching how [`RecordDecisionParams::confidence`] validates
/// its own range at the call site instead of leaning on the type system.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentTaskOutput {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub title: String,
    pub description: String,
    /// One of `open`, `in_progress`, `blocked`, `done`, `cancelled`.
    pub status: String,
    /// One of `low`, `normal`, `high`, `urgent`.
    pub priority: String,
    /// The subject that currently holds this task's claim, if any.
    pub claimed_by: Option<String>,
    pub claimed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub completed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub author_subject: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub spec_change_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    /// Backlog item 10 (tasks/improve_25-08.md): set when this task is a
    /// reviewer follow-up tied to one specific merge request.
    pub merge_request_id: Option<Uuid>,
    /// task 2.1: free-text labels a harness interprets on its own. `[]`
    /// when untagged, always present.
    pub skill_tags: Vec<String>,
    /// Why a `blocked` task waits: `dependencies`, `clarification`, `decomposition` or `evidence_unresolved`. A task
    /// blocked for decomposition returns to the queue only by a person's action (REQ-ACI-017).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// REQ-ACI-029: present only while the task's chain waits for its model provider's limit (`list_tasks`); absent, not
    /// zero or empty, for a task that does not wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_limit_wait: Option<ModelLimitWaitOutput>,
    /// REQ-STS-001: the task may start no earlier than this. Absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_not_before: Option<chrono::DateTime<chrono::Utc>>,
    /// REQ-STS-005: what an `open` task waits for: `scheduled` (its start time) or `queued` (with the reason); absent when it
    /// waits for nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch_wait: Option<DispatchWaitOutput>,
    /// REQ-SEC-001: the scenarios this task proves and the `.platform/tasks.yaml` task that runs each check, or why a binding
    /// is unresolved (`blocked_reason` `evidence_unresolved`). Absent when adoption bound nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_binding: Option<serde_json::Value>,
}

/// What an open task waits for before an agent starts it (the same fact REST carries as `dispatch_wait`).
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DispatchWaitOutput {
    /// `scheduled` or `queued`.
    pub kind: String,
    /// `start_time`, `profile_slot`, `deployment_paused`, `execution_paused` or `token_budget`.
    pub reason: String,
    pub until: Option<chrono::DateTime<chrono::Utc>>,
}

/// The same fact the REST task response carries as `model_limit_wait`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ModelLimitWaitOutput {
    /// Catalog slug of the deployment the chain waits on, when the catalog still has it.
    pub deployment: Option<String>,
    pub deployment_id: Option<Uuid>,
    /// `provider_header`, `provider_body`, `deployment_budget`, `circuit_breaker` or `unknown`.
    pub limit_source: String,
    /// When the next attempt starts.
    pub resumes_at: chrono::DateTime<chrono::Utc>,
    pub waited_seconds: i64,
    pub limit_seconds: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateTaskParams {
    pub repo_id: Uuid,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// One of `low`, `normal`, `high`, `urgent`. Defaults to `normal`.
    #[serde(default = "default_task_priority")]
    pub priority: String,
    /// Backlog item 10 (tasks/improve_25-08.md): ties this task to a
    /// merge request in the same repo. Mirrors REST's `create_task`
    /// linking, checked with the same `owned_mr` scoping every other MR
    /// lookup here uses (any status accepted -- linking a task to an
    /// already-merged/closed MR is harmless bookkeeping, not an error).
    #[serde(default)]
    pub merge_request_id: Option<Uuid>,
    /// `agent-writes-carry-their-trace`: the repository's standing
    /// `operations` change (from `ensure_operations_change`), when this
    /// task is one ad-hoc item of work that will carry the write trace.
    /// Must be that repository's operations change; adopted spec-change
    /// tasks come from `adopt_spec_change`, not here.
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    /// `agent-task-orchestration` task 2.1: free-text labels a harness
    /// interprets on its own (e.g. load a same-named skill, if it has
    /// one). The platform validates only the form (non-empty, no
    /// newline, a length cap, no exact duplicate) via
    /// `validate_skill_tags`, never the content.
    #[serde(default)]
    pub skill_tags: Vec<String>,
    /// REQ-STS-001: the task may start no earlier than this (RFC 3339, at most 30 days ahead); an agent can queue a task for the
    /// night. Until then it is not dispatched and `claim_task` answers with the time. Omit to start at once.
    #[serde(default)]
    pub start_not_before: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct ListOpenTasksParams {
    pub repo_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct ListTasksParams {
    pub repo_id: Uuid,
    /// Optional task state: open, in_progress, blocked, done, or cancelled.
    pub status: Option<String>,
    /// Optional merge request whose linked tasks should be selected.
    pub merge_request_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListTasksOutput {
    pub tasks: Vec<AgentTaskOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskIdParams {
    pub repo_id: Uuid,
    pub task_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CompleteTaskParams {
    pub repo_id: Uuid,
    pub task_id: Uuid,
    /// The merge request of this repository that delivered the task. Stored on the task; omitted, the task keeps the merge
    /// request it already has.
    #[serde(default)]
    pub merge_request_id: Option<Uuid>,
}

/// `agent-task-orchestration` task 1.3 (REQ-AEP-004). `blocking_task_id`
/// may live in a different repository -- design.md, Развилка 3 decided
/// the dependency graph is cross-repository from the start, unlike
/// `CreateTaskParams::merge_request_id`'s deliberately same-repo link.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskDependencyParams {
    pub repo_id: Uuid,
    pub task_id: Uuid,
    pub blocking_task_id: Uuid,
}

/// A blocker or dependent task -- deliberately narrower than
/// [`AgentTaskOutput`], just enough to identify and triage, not a full
/// mirror.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DependencyTaskOutput {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub title: String,
    /// One of `open`, `in_progress`, `done`, `cancelled`, `blocked`.
    pub status: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListDependencyTasksOutput {
    pub tasks: Vec<DependencyTaskOutput>,
}
