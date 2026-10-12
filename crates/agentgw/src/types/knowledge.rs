//! Parameters and answers of the knowledge tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExplainCommitParams {
    pub repo_id: Uuid,
    /// A branch/tag short name, a full ref, or a raw commit sha —
    /// resolved the same way every other ref-accepting tool here does.
    /// Empty means this repository's own default branch's current tip.
    #[serde(default)]
    pub commit: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DecisionRecordSummary {
    pub id: Uuid,
    pub title: String,
    pub body: String,
    pub author_subject: String,
    pub commit_sha: Option<String>,
    pub mr_id: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MergeRequestSummary {
    pub id: Uuid,
    pub title: String,
    pub description: String,
    pub author_subject: String,
    pub source_branch: String,
    pub target_branch: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct MrReviewSummary {
    pub reviewer_subject: String,
    pub state: String,
    pub submitted_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskReferenceSummary {
    pub reference_text: String,
    pub tracker_name: String,
    pub resolved_title: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ExplainCommitOutput {
    pub commit_sha: String,
    /// `None` when the commit exists in git but hasn't been indexed into
    /// `commit_index` (P2-6's own read-model) yet -- the rest of the
    /// bundle (decision records, task references) still resolves either
    /// way, since none of it actually depends on `commit_index`.
    pub commit_message: Option<String>,
    pub commit_author: Option<String>,
    pub decision_records: Vec<DecisionRecordSummary>,
    /// Only ever `Some` when `commit` is itself a real merge commit — see
    /// this crate's own module doc for why.
    pub merge_request: Option<MergeRequestSummary>,
    pub mr_reviews: Vec<MrReviewSummary>,
    pub mr_decision_records: Vec<DecisionRecordSummary>,
    pub task_references: Vec<TaskReferenceSummary>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ResolveTaskReferencesParams {
    pub repo_id: Uuid,
    /// A branch/tag short name, a full ref, or a raw commit sha —
    /// resolved the same way every other ref-accepting tool here does.
    /// Empty means this repository's own default branch's current tip.
    #[serde(default)]
    pub commit: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ResolvedTaskReference {
    pub reference_text: String,
    pub tracker_name: String,
    /// Cached at index time (`indexer::extract_and_resolve_task_references`'s
    /// own best-effort `TaskTrackerConnector::resolve()` call) -- may be
    /// stale, or `None` if that call hasn't succeeded yet.
    pub cached_title: Option<String>,
    /// Fetched fresh, in this same call -- the actual point of this tool
    /// over `explain_commit`'s own (cache-only) `task_references`. `None`
    /// when the tracker is unreachable/erroring (best-effort, same
    /// "a tracker outage delays a title, never blocks" contract this
    /// platform already applies at index time) or genuinely has no such
    /// issue -- both real, ordinary outcomes, not this tool call failing.
    pub live_title: Option<String>,
    /// Resolved from the matching pattern's own `url_template` (UI-8a),
    /// same as `GET /repos/{id}/commits/{sha}/task-references` (UI-8b's
    /// own REST route) returns -- `None` under the identical real
    /// conditions that route already documents (no org, no
    /// `url_template` configured, or no pattern left for this tracker).
    pub url: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ResolveTaskReferencesOutput {
    pub commit_sha: String,
    pub references: Vec<ResolvedTaskReference>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindTaskReferencesParams {
    pub repo_id: Uuid,
    /// The exact task-reference text to search for -- the same fully
    /// extracted, normalized text `extract_references` records (e.g. an
    /// already-known task-tracker key), not a substring or regex.
    pub reference_text: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TaskReferenceMatch {
    pub sha: String,
    pub tracker_name: String,
    /// Cached at index time -- `None` if resolution hasn't succeeded yet.
    /// Unlike `resolve_task_references`, this tool never makes a live
    /// tracker call itself: it can return many matches across a whole
    /// repo's history, and a live fetch per match has a genuinely
    /// different performance/reliability profile than one commit's worth
    /// (the same reasoning that already split `resolve_task_references`
    /// out of `explain_commit` as its own opt-in tool applies here too).
    pub resolved_title: Option<String>,
    pub url: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct FindTaskReferencesOutput {
    pub reference_text: String,
    /// Oldest first -- the same order `TaskReferenceRepository::
    /// list_references_by_text` returns, so the first match is genuinely
    /// "when this task was first touched."
    pub matches: Vec<TaskReferenceMatch>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RecordDecisionParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    pub title: String,
    pub body: String,
    /// A branch/tag short name, a full ref, or a raw commit sha this
    /// decision explains. At least one of `commit`/`mr_id` must be given
    /// — mirrors `decision_record`'s own `CHECK` constraint.
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub mr_id: Option<Uuid>,
    /// NF-4: see [`ValidateProposedChangeParams::model_id`]'s own doc.
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
    /// NF-4: the calling agent's own self-reported confidence in this
    /// decision record, `0.0..=1.0` -- unlike `author_kind` (derived
    /// from the token, never caller-asserted), this is a genuine
    /// self-assessment with no other source, so it's caller-supplied by
    /// design. Validated at the call site, not just by the DB's own
    /// `CHECK`, so a bad value gets a real MCP error, not a bare
    /// constraint-violation message.
    #[serde(default)]
    pub confidence: Option<f32>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RecordDecisionOutput {
    pub id: Uuid,
}
