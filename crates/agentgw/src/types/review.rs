//! Parameters and answers of the review tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListCommentsParams {
    pub repo_id: Uuid,
    pub sha: String,
}

/// NF-22: mirrors `apps/server::commit_comments::CommitCommentResponse`
/// field-for-field, minus `repo_id`/`sha` (already known from the
/// request). `agent-task-orchestration` task 4.1 adds `category`/
/// `severity` — this tool stays scoped to commit-anchored comments
/// (`sha` in `ListCommentsParams` below). `post_comment` accepts either a
/// commit anchor or an MR anchor, matching the two REST creation paths.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CommitCommentSummary {
    pub id: Uuid,
    pub author_subject: String,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
    pub category: Option<String>,
    pub severity: Option<String>,
    pub review_state: Option<String>,
    /// `review-work-items` task 2.1.
    pub diff_base_sha: Option<String>,
    pub diff_head_sha: Option<String>,
    pub side: Option<String>,
    pub line_end: Option<i32>,
    /// `review-work-items` task 2.6 — see `metadata::CommentAttribution`'s
    /// own doc. All three `None` together means no attribution was
    /// recorded (every comment before `0120`, or a system-generated one).
    pub author_kind: Option<String>,
    pub grant_name_snapshot: Option<String>,
    pub agent_run_id: Option<Uuid>,
    /// `review-work-items` task 2.2 — see `PostCommentParams::parent_id`
    /// and `metadata::ReplyTo`. Both `None` together for a root comment.
    pub parent_id: Option<Uuid>,
    pub root_id: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListCommentsOutput {
    pub comments: Vec<CommitCommentSummary>,
}

/// `review-work-items` task 2.2 (design.md R1: "Загрузка дерева
/// ограничена/постранично"): mirrors
/// `apps/server::commit_comments::ListRepliesQuery` field-for-field.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListRepliesParams {
    pub repo_id: Uuid,
    /// The root comment's own id -- the discussion to load replies for.
    pub comment_id: Uuid,
    /// The last reply's own `created_at` from the previous page, RFC
    /// 3339 -- omitted for the first page.
    #[serde(default)]
    pub after: Option<chrono::DateTime<chrono::Utc>>,
    /// Defaults to 20; capped at 100 so a caller can't force an
    /// unbounded scan.
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListRepliesOutput {
    pub replies: Vec<CommitCommentSummary>,
    /// The true total number of replies under this root, regardless of
    /// how many are in this page.
    pub total: i64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TransitionReviewTaskParams {
    pub repo_id: Uuid, pub comment_id: Uuid, pub state: String,
    #[serde(default)] pub reason: Option<String>,
    #[serde(default)] pub category: Option<String>,
    #[serde(default)] pub severity: Option<String>,
    #[serde(default)] pub model_id: Option<String>,
    #[serde(default)] pub prompt_hash: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListReviewTaskHistoryParams { pub repo_id: Uuid, pub comment_id: Uuid }

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ReviewTaskHistorySummary {
    pub id: Uuid, pub comment_id: Uuid, pub from_state: Option<String>, pub to_state: String,
    pub actor_subject: String, pub actor_kind: Option<String>, pub agent_run_id: Option<Uuid>, pub agent_identity_id: Option<Uuid>, pub reason: Option<String>,
    pub category_before: Option<String>, pub category_after: Option<String>, pub severity_before: Option<String>, pub severity_after: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListReviewTaskHistoryOutput { pub history: Vec<ReviewTaskHistorySummary> }

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PostCommentParams {
    pub repo_id: Uuid,
    /// Exactly one of `sha` and `mr_id` must be set.
    #[serde(default)]
    pub sha: Option<String>,
    #[serde(default)]
    pub mr_id: Option<Uuid>,
    pub body: String,
    /// `file_path` and `line` must both be set (an inline comment, the
    /// same shape a Merge Request diff line comment uses) or both
    /// omitted (a general comment on the commit) -- the identical rule
    /// `apps/server::commit_comments::create_comment` enforces over
    /// REST.
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub line: Option<i32>,
    /// `comment` / `improvement` / `issue` -- always optional.
    #[serde(default)]
    pub category: Option<String>,
    /// `minor` / `major` / `blocking` -- required exactly when
    /// `category` is `issue`, forbidden otherwise, the same rule
    /// `apps/server::commit_comments::parse_classification` enforces
    /// over REST.
    #[serde(default)]
    pub severity: Option<String>,
    /// `review-work-items` task 2.1: the diff version this comment was
    /// composed against. Only meaningful with `mr_id` set — a lone
    /// commit has no second side to diff it against. All four (these
    /// three plus `line_end`) or none, the same rule REST's
    /// `parse_anchor_fields` enforces.
    #[serde(default)]
    pub diff_base_sha: Option<String>,
    #[serde(default)]
    pub diff_head_sha: Option<String>,
    /// `"old"` / `"new"`.
    #[serde(default)]
    pub side: Option<String>,
    /// Present makes `line` the range start of a multi-line anchor
    /// instead of duplicating it; requires the three fields above.
    #[serde(default)]
    pub line_end: Option<i32>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
    /// `review-work-items` task 2.2: the comment this one replies to, in
    /// the same discussion. `None` (the default) makes this a new,
    /// top-level discussion. Must target the same `sha`/`mr_id` as this
    /// comment itself, the same rule REST's `resolve_reply_to` enforces.
    #[serde(default)]
    pub parent_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AnnotationParams {
    pub file: String,
    pub line: i32,
    pub message: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PostCheckRunParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub agent_run_id: Option<Uuid>,
    #[serde(default)]
    pub mr_id: Option<Uuid>,
    pub sha: String,
    pub context: String,
    /// `"queued"`, `"in_progress"`, or `"completed"`.
    pub status: String,
    /// Required when `status = "completed"`; see `metadata::CheckConclusion`.
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub details_json: serde_json::Value,
    #[serde(default)]
    pub target_url: Option<String>,
    #[serde(default)]
    pub annotations: Vec<AnnotationParams>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AnnotationSummary {
    pub file: String,
    pub line: i32,
    pub message: String,
}

/// NF-22: mirrors `apps/server::check_runs::CheckRunResponse`
/// field-for-field.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CheckRunSummary {
    pub id: Uuid,
    pub sha: String,
    pub context: String,
    pub status: &'static str,
    pub conclusion: Option<&'static str>,
    pub target_url: Option<String>,
    pub annotations: Vec<AnnotationSummary>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}
