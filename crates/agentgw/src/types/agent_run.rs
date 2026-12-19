//! Parameters and answers of the agent run tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListAgentActivityParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema, sqlx::FromRow)]
pub struct AgentActivityEntry {
    pub subject: String,
    pub token_kind: String,
    pub action: String,
    pub resource_ref: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub outcome: Option<String>,
    /// Human-readable context for actions that create a durable record.
    /// `record_decision` stores its UUID in `resource_ref`; joining the
    /// decision row here keeps the activity feed useful to people without
    /// making them resolve an internal UUID by hand.
    pub decision_title: Option<String>,
    pub decision_body: Option<String>,
    pub decision_commit_sha: Option<String>,
    pub decision_mr_id: Option<Uuid>,
    /// Attribution captured from the MCP request, when the caller supplied
    /// it. This is deliberately optional for old provenance rows. The trace
    /// fields below are similarly nullable for legacy actions, but populated
    /// with server-confirmed artifact references for the new linked flow.
    pub model_id: Option<String>,
    pub session_id: Option<String>,
    pub agent_run_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub commit_sha: Option<String>,
    pub merge_request_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListAgentActivityOutput {
    pub entries: Vec<AgentActivityEntry>,
}

/// Durable execution state exposed through MCP. The grant secret is returned
/// only by `create_agent_run`; all subsequent reads deliberately omit it.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentRunOutput {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub execution_plan_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub profile_id: Option<String>,
    pub profile_version: Option<i32>,
    /// Stable verified executor identity; different from subject, grant and Run.
    pub agent_identity_id: Option<Uuid>,
    pub deployment_catalog_entity_id: Option<Uuid>,
    pub gateway_mode: String,
    pub status: String,
    pub context_pack_id: Option<Uuid>,
    /// Hash of the immutable Context Pack manifest attached to this run.
    /// It is safe to repeat on reads because it is not a credential and
    /// lets an agent/auditor pin the exact context used for the run.
    pub context_pack_manifest_hash: Option<String>,
    pub grant_id: Option<Uuid>,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reported_cost_micros: Option<i64>,
    pub usage_source: Option<String>,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    /// A detailed journal was written for this run (the setting when it was created); read it with `get_agent_run_journal`.
    pub journal_enabled: bool,
    /// The worker could not record some entries; the journal is missing them from `journal_first_missing_seq`.
    pub journal_incomplete: bool,
    pub journal_first_missing_seq: Option<i32>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// The immutable deterministic policy result created with this run.
    /// Reads omit the secret grant but keep this decision visible.
    pub policy_decision_id: Option<Uuid>,
    pub risk_class: Option<String>,
    pub grant_token: Option<String>,
    /// Ordered, server-observed facts attached to this run.
    pub timeline: Vec<AgentRunTimelineEntry>,
    /// Shared, sanitized diagnostic view. Populated on the single-run read, not list summaries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<crate::task_history::DiagnosticProjection>,
    /// Per-request usage receipts are included only by `get_agent_run`, never by list responses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_receipts: Option<Vec<AgentRunUsageReceiptOutput>>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentRunUsageReceiptOutput {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub request_state: String,
    pub request_outcome: String,
    pub is_unknown: bool,
    pub provider_usage: Option<serde_json::Value>,
    pub server_recorded_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentRunTimelineEntry {
    pub event_type: String,
    pub action: Option<String>,
    pub resource_ref: Option<String>,
    pub outcome: Option<String>,
    pub subject: Option<String>,
    pub token_kind: Option<String>,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub commit_sha: Option<String>,
    pub merge_request_id: Option<Uuid>,
    pub sha: Option<String>,
    pub context: Option<String>,
    pub conclusion: Option<String>,
    pub risk_class: Option<String>,
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateAgentRunParams {
    pub repo_id: Uuid,
    /// User-reported (2026-09-09): required with no stated convention,
    /// so an agent calling this had to stop and ask what to put here.
    /// It is free text, not a fixed enum -- the platform is deliberately
    /// harness-agnostic (`agent_run.harness` carries no `CHECK` constraint,
    /// unlike `token_kind` beside it) -- but a real convention already
    /// exists in practice and this documents it rather than leaving it
    /// implicit: a short, lowercase identifier for the actual coding
    /// agent/tool driving this run, e.g. `codex`, `claude`, `opencode`,
    /// `cursor` (the first two are what this platform's own
    /// `demo/run-external-agent.sh` already uses). It is pure attribution
    /// -- shown on the run's own record and folded into the derived grant
    /// name `agent-run-<harness>` -- never branched on server-side, so an
    /// unlisted tool's own name is exactly as valid as these examples, not
    /// a fallback.
    pub harness: String,
    #[serde(default)] pub provider: Option<String>,
    #[serde(default)] pub model_id: Option<String>,
    #[serde(default)] pub system_id: Option<Uuid>,
    #[serde(default)] pub spec_change_id: Option<Uuid>,
    #[serde(default)] pub agent_task_id: Option<Uuid>,
    #[serde(default)] pub repository_change_id: Option<Uuid>,
    #[serde(default)] pub parent_run_id: Option<Uuid>,
    #[serde(default)] pub profile_id: Option<String>,
    #[serde(default)] pub profile_version: Option<i32>,
    /// A run of the context A/B sample names the merged merge request that solved its task; the compiled context pack of
    /// this run leaves out that merge request, its commits and the files it added. Leave it out for an ordinary run.
    #[serde(default)] pub reference_merge_request_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListAgentRunsParams {
    pub repo_id: Uuid,
    #[serde(default)] pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListAgentRunsOutput {
    pub runs: Vec<AgentRunOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetAgentRunParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetTaskHistoryParams {
    pub repo_id: Uuid,
    pub task_id: Uuid,
    /// Return events after this `seq` (0 or absent: from the start). Use the previous page's `next_after_seq`.
    #[serde(default)]
    pub after_seq: Option<i32>,
    /// At most this many events (default 100, at most 500).
    #[serde(default)]
    pub limit: Option<i64>,
}

/// `get_task_diagnostics`: the task's whole current diagnostic picture (REQ-MAR-001) -- the same
/// projection the REST route serves.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetTaskDiagnosticsParams {
    pub repo_id: Uuid,
    pub task_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetAgentRunJournalParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
    /// Return entries after this `seq` (0 or absent: from the start). Use the previous page's `next_after_seq`.
    #[serde(default)]
    pub after_seq: Option<i32>,
    /// At most this many entries (default 50, at most 200); a page of large entries may end earlier.
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FailureReport {
    /// One of `no_edit`, `invalid_call`, `plan_invalid`, `compile_error`, `test_failed`, `stuck`,
    /// `unclear_task`, `task_too_large`, `test_not_red`, `evidence_invalid`, `provider_unavailable`.
    pub class: String,
    /// Structured evidence for the next attempt: a JSON object, at most 16 KiB.
    #[serde(default = "empty_failure_data")]
    pub data: serde_json::Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProveTaskEvidenceParams {
    pub repo_id: Uuid,
    /// The coding attempt whose task's declared checks are run.
    pub agent_run_id: Uuid,
    /// The attempt's base: a branch/tag short name or a commit SHA. The checks run on the resolved SHA.
    #[serde(default)]
    pub r#ref: String,
    /// The validation image for the declared checks. Needed only when the task declares one.
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DeclaredCheckOutput {
    pub requirement_id: String,
    pub scenario_key: String,
    pub verification_context: String,
    /// The Check Run context the platform recorded for this run on `sha`.
    pub check_context: String,
    /// The repository task and its dependencies, in order.
    pub commands: Vec<Vec<String>>,
    /// `red`, `green`, `no_tests`, `compile_error` or `unproven` (REQ-ACI-015).
    pub verdict: String,
    pub tests_run: u64,
    pub logs_tail: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ProveTaskEvidenceOutput {
    /// The exact commit the checks ran on.
    pub sha: String,
    /// Empty when the task declares no check: the attempt proves itself with a test it writes (ACI28 path A).
    pub checks: Vec<DeclaredCheckOutput>,
    /// Why the task's declared checks cannot be run on `sha`; the attempt ends as `evidence_invalid`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TransitionAgentRunParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
    pub status: String,
    #[serde(default)] pub summary: Option<String>,
    /// `needs_decomposition` ends the chain and blocks the run's task for decomposition; it needs
    /// `status = failed` and a `failure` of class `task_too_large`. `needs_clarification` ends it
    /// and blocks the task for clarification; it needs a `failure` of class `evidence_invalid` or `unclear_task`.
    #[serde(default)] pub outcome: Option<String>,
    /// agent-coding-iteration REQ-ACI-011: why an attempt failed, as one class from a fixed list plus
    /// structured data. Only with `status = failed`, and sent in the call that ends the run: that call
    /// revokes the run's grant, so there is no later one. A report the platform refuses refuses the call.
    #[serde(default)] pub failure: Option<FailureReport>,
    /// `agent-run-usage-reporting` (REQ-AOBS-003): a harness's own
    /// self-report of what this run cost -- the server cannot compute
    /// this itself. All four optional; `COALESCE`d onto the run rather
    /// than overwritten, so a later transition that omits them doesn't
    /// erase an earlier report (see `metadata::AgentRunUsageReport`'s own
    /// doc).
    #[serde(default)] pub input_tokens: Option<i64>,
    #[serde(default)] pub output_tokens: Option<i64>,
    #[serde(default)] pub reported_cost_micros: Option<i64>,
    #[serde(default)] pub usage_source: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RecordAgentRunUsageParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
    pub request_key: String,
    pub origin: String,
    /// The deployment this turn was admitted against, when it is not the run's own (an advisor's).
    #[serde(default)] pub deployment_catalog_entity_id: Option<Uuid>,
    #[serde(default)] pub input_tokens: Option<i64>,
    #[serde(default)] pub output_tokens: Option<i64>,
    /// Provider counters with their normalized interpretation and price evidence (or explicit unknowns).
    #[serde(default)] pub provider_usage: Option<serde_json::Value>,
    pub request_outcome: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RecordAgentRunUsageOutput {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: Uuid,
    pub agent_run_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub provider_usage: Option<serde_json::Value>,
    pub is_unknown: bool,
    pub request_outcome: String,
    pub server_recorded_at: chrono::DateTime<chrono::Utc>,
    pub created: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ApproveAgentRunPolicyParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
    pub policy_evaluation_id: Uuid,
    #[serde(default)] pub reason: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AgentRunPolicyApprovalOutput {
    pub approval_id: Uuid,
    pub repo_id: Uuid,
    pub run_id: Uuid,
    pub policy_evaluation_id: Uuid,
    pub action: String,
    pub risk_class: String,
    pub approved_by: String,
    pub approver_kind: String,
    pub reason: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ContextPackRepositoryStaleness {
    pub repo_id: Uuid,
    pub current_source_sha: Option<String>,
    pub is_stale: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CompileContextPackParams {
    /// The repository of the task.
    pub repo_id: Uuid,
    /// A task of an adopted change.
    pub agent_task_id: Uuid,
    /// The most the items may add up to, as an estimate of tokens (default 6000).
    #[serde(default)] pub budget_tokens: Option<u64>,
    /// Search hits taken from each index (default 20); 0 turns the search lane off.
    #[serde(default)] pub hits_per_kind: Option<i64>,
}

/// What `compile_context_pack` answers: the manifest, and the text of the items it lists.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CompiledContextOutput {
    pub task_id: Uuid,
    /// Schema version 3: every item with its reason, source, digest, tokens and lane; what did not fit; what could not be read.
    pub manifest: serde_json::Value,
    /// The text of each item of `manifest.items`, by its `key`. The manifest itself holds digests only.
    pub contents: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ContextPackOutput {
    pub id: Uuid,
    pub run_id: Uuid,
    pub repo_id: Uuid,
    pub source_sha: String,
    pub manifest: serde_json::Value,
    pub manifest_hash: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Legacy primary-repository freshness, retained for repository-scoped callers.
    pub current_source_sha: Option<String>,
    pub is_stale: Option<bool>,
    /// Read-time freshness for every repository in a multi-repository pack.
    pub repository_staleness: Vec<ContextPackRepositoryStaleness>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ContextRetrievalInput {
    /// The originating tool or retrieval family, e.g.
    /// `semantic_search_specifications` or `find_code_references`.
    pub kind: String,
    /// The natural-language query that produced the result.
    pub query: String,
    /// Tool-specific source identity. It is retained as evidence, never
    /// promoted into the authoritative section.
    pub source: serde_json::Value,
    /// The returned hit or compact evidence associated with the source.
    #[serde(default)]
    pub evidence: serde_json::Value,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateContextPackParams {
    /// Retained anchor for run linkage and repository-scope compatibility.
    pub repo_id: Uuid,
    pub run_id: Uuid,
    #[serde(default)] pub r#ref: String,
    /// Explicit System/change scope; both values are required together.
    #[serde(default)] pub system_id: Option<Uuid>,
    #[serde(default)] pub spec_change_id: Option<Uuid>,
    /// Explicit workspace scope, mutually exclusive with System/change fields.
    #[serde(default)] pub workspace_id: Option<Uuid>,
    /// Search evidence stays explicitly non-authoritative.
    #[serde(default)] pub retrieval_results: Vec<ContextRetrievalInput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetContextPackParams {
    pub repo_id: Uuid,
    pub pack_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateCheckpointParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
    pub task_id: Uuid,
    pub schema_version: i32,
    pub manifest: serde_json::Value,
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    #[serde(default)]
    pub context_pack_id: Option<Uuid>,
    #[serde(default)]
    pub artifacts: Vec<CheckpointArtifactParams>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CheckpointArtifactParams {
    pub path: String,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default = "default_checkpoint_mode")]
    pub file_mode: i32,
    #[serde(default)]
    pub is_deleted: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub content_type: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetCheckpointParams {
    pub repo_id: Uuid,
    pub checkpoint_id: Uuid,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListCheckpointsParams {
    pub repo_id: Uuid,
    pub run_id: Uuid,
}

/// A JSON object whose members the tool does not fix. `serde_json::Value` has no root `type`, and
/// MCP clients require `outputSchema.type` to be `"object"`, so this states it.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct ObjectOutput(pub serde_json::Value);

impl schemars::JsonSchema for ObjectOutput {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ObjectOutput".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "object" })
    }
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListCheckpointsOutput {
    pub checkpoints: Vec<serde_json::Value>,
}
