//! `COMMIT_COMMENT` (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8) —
//! general or inline comments anchored to a commit SHA, independent of
//! any MR. `file_path`/`line` are both `None` for a general comment,
//! both `Some` for an inline (file + line) one — no separate "kind"
//! column, since the two are already distinguishable by whether the
//! location fields are present.
//!
//! `agent-task-orchestration` task 4.1: a comment may instead anchor to
//! a merge request as a whole (`sha`/`mr_id` — exactly one of the two,
//! [`CommentTarget`] makes that a type-level fact rather than a
//! caller-enforced convention on two separate nullable parameters), and
//! carry an optional [`CommentCategory`]/[`CommentSeverity`] pair
//! regardless of which target it has. The table keeps its
//! (now-inaccurate) name on purpose — renaming it is separate work with
//! its own real cost, out of this task's own scope.

use crate::mr_review::ReviewAuthorKind;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

/// Which of the two shapes `commit_comment` accepts this comment names —
/// exactly one, enforced here at the type level rather than by two
/// separate `Option` parameters a caller could set both or neither of.
#[derive(Debug, Clone, Copy)]
pub enum CommentTarget<'a> {
    Commit(&'a Oid),
    MergeRequest(Uuid),
}

/// Which side of a diff hunk an anchored line belongs to — `old` for a
/// removed/context line as shown on the base side, `new` for an
/// added/context line as shown on the head side. `commit_comment.side`
/// (`0119`) stores this as `TEXT CHECK (side IN ('old', 'new'))`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffSide {
    Old,
    New,
}

impl DiffSide {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiffSide::Old => "old",
            DiffSide::New => "new",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "old" => Ok(DiffSide::Old),
            "new" => Ok(DiffSide::New),
            other => Err(Error::Other(format!("unknown commit_comment.side {other:?} in a stored row"))),
        }
    }
}

/// `review-work-items` task 2.1 (design.md R1): the diff version a
/// merge-request-anchored comment was composed against — base/head
/// commit pair and which side of the diff the anchored line belongs to.
/// `file_path`/`line` (existing parameters, not part of this struct)
/// remain the anchor's path and range start; `line_end`, when set here,
/// makes `line` the range start of a multi-line anchor instead of
/// duplicating it. Only meaningful for [`CommentTarget::MergeRequest`] —
/// `commit_comment_diff_anchor_chk` (`0119`) enforces that pairing at
/// the database level, the same way severity-iff-issue already is.
#[derive(Debug, Clone, Copy)]
pub struct DiffAnchor<'a> {
    pub base_sha: &'a Oid,
    pub head_sha: &'a Oid,
    pub side: DiffSide,
    pub line_end: Option<i32>,
}

/// `agent-task-orchestration` task 4.1 (design.md): "просто комментарий,
/// задача/улучшение, ошибка/риск," verbatim from the interview. Always
/// optional — an ordinary human comment on a commit is not required to
/// carry one; the platform does not invent a category where none was
/// named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentCategory {
    Comment,
    Improvement,
    Issue,
}

impl CommentCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            CommentCategory::Comment => "comment",
            CommentCategory::Improvement => "improvement",
            CommentCategory::Issue => "issue",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "comment" => Ok(CommentCategory::Comment),
            "improvement" => Ok(CommentCategory::Improvement),
            "issue" => Ok(CommentCategory::Issue),
            other => Err(Error::Other(format!("unknown commit_comment.category {other:?} in a stored row"))),
        }
    }
}

/// Lifecycle state of an issue-backed review task. Ordinary comments and
/// improvements keep this field absent; a legacy or newly-created issue
/// always starts at ReviewTaskState::Open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewTaskState {
    Open,
    Addressed,
    Resolved,
    Dismissed,
}
impl ReviewTaskState {
    pub fn as_str(&self) -> &'static str { match self { Self::Open => "open", Self::Addressed => "addressed", Self::Resolved => "resolved", Self::Dismissed => "dismissed" } }
    pub fn parse(s: &str) -> Result<Self> { match s { "open" => Ok(Self::Open), "addressed" => Ok(Self::Addressed), "resolved" => Ok(Self::Resolved), "dismissed" => Ok(Self::Dismissed), other => Err(Error::Other(format!("unknown review task state {other:?}"))) } }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewTaskHistory {
    pub id: Uuid, pub comment_id: Uuid, pub from_state: Option<ReviewTaskState>, pub to_state: ReviewTaskState,
    pub actor_subject: String, pub actor_kind: Option<ReviewAuthorKind>, pub agent_run_id: Option<Uuid>, pub agent_identity_id: Option<Uuid>, pub reason: Option<String>,
    pub category_before: Option<CommentCategory>, pub category_after: Option<CommentCategory>,
    pub severity_before: Option<CommentSeverity>, pub severity_after: Option<CommentSeverity>, pub created_at: DateTime<Utc>,
}
pub fn validate_review_task_transition(comment: &CommitComment, actor_subject: &str, actor_kind: ReviewAuthorKind, target: ReviewTaskState, category_after: Option<CommentCategory>, severity_after: Option<CommentSeverity>) -> Result<()> {
    let current = comment.review_state.ok_or_else(|| Error::InvalidInput("comment is not a review task".to_string()))?;
    if comment.category != Some(CommentCategory::Issue) { return Err(Error::InvalidInput("review tasks require category=issue".to_string())); }
    if current == ReviewTaskState::Addressed
        && target == ReviewTaskState::Addressed
        && category_after == comment.category
        && severity_after == comment.severity
    {
        return Ok(());
    }
    let allowed = matches!((current, target),
        (ReviewTaskState::Open, ReviewTaskState::Addressed) | (ReviewTaskState::Addressed, ReviewTaskState::Resolved) |
        (ReviewTaskState::Open, ReviewTaskState::Dismissed) | (ReviewTaskState::Addressed, ReviewTaskState::Dismissed) |
        (ReviewTaskState::Resolved, ReviewTaskState::Open) | (ReviewTaskState::Dismissed, ReviewTaskState::Open));
    if !allowed { return Err(Error::InvalidInput(format!("invalid review task transition {} -> {}", current.as_str(), target.as_str()))); }
    // R2 allows the human issue author to accept or dismiss; presenter
    // independence is checked against the addressed history in the repository.
    if target != ReviewTaskState::Addressed && actor_kind == ReviewAuthorKind::Agent && actor_subject == comment.author_subject { return Err(Error::Forbidden("the issue author cannot independently accept, dismiss, or reopen their own review task".to_string())); }
    if target == ReviewTaskState::Dismissed && comment.severity == Some(CommentSeverity::Blocking) && actor_kind == ReviewAuthorKind::Agent {
        return Err(Error::Forbidden("an agent cannot dismiss a blocking review task; a person decides that".to_string()));
    }
    if category_after != Some(CommentCategory::Issue) && target != ReviewTaskState::Dismissed { return Err(Error::InvalidInput("reclassifying a review task away from issue is only allowed while dismissing it".to_string())); }
    if category_after == Some(CommentCategory::Issue) && severity_after.is_none() { return Err(Error::InvalidInput("issue review tasks require severity".to_string())); }
    if comment.severity == Some(CommentSeverity::Blocking)
        && target != ReviewTaskState::Dismissed
        && severity_after != Some(CommentSeverity::Blocking)
    {
        return Err(Error::Forbidden("blocking severity may only be weakened as part of a dismissal".to_string()));
    }
    Ok(())
}
/// A scale deliberately independent of Agent Run's own `risk_class`
/// (`LOW`/`MEDIUM`/`HIGH`) — a found problem's severity is not the same
/// measurement as trust in an agent's action (design.md, Развилка 7).
/// Meaningful, and required, only when [`CommentCategory::Issue`] is
/// set; `commit_comment_severity_only_for_issue_chk` enforces that
/// pairing at the database level, not just here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentSeverity {
    Minor,
    Major,
    Blocking,
}

impl CommentSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            CommentSeverity::Minor => "minor",
            CommentSeverity::Major => "major",
            CommentSeverity::Blocking => "blocking",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "minor" => Ok(CommentSeverity::Minor),
            "major" => Ok(CommentSeverity::Major),
            "blocking" => Ok(CommentSeverity::Blocking),
            other => Err(Error::Other(format!("unknown commit_comment.severity {other:?} in a stored row"))),
        }
    }
}

/// `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012): a
/// verified, snapshot-in-time record of which principal actually posted
/// this comment. Built by the caller (`apps/server::commit_comments`,
/// `crates/agentgw::post_comment`) from its own already-verified
/// `Claims` — **never** from anything in the request body, since a
/// client-supplied name is not an identity and the whole point of this
/// type is closing exactly that trap. `grant_name` is copied onto the
/// comment row as `grant_name_snapshot` at write time (`0120`'s own
/// doc): a grant renamed afterward must not rewrite this comment's own
/// history.
#[derive(Debug, Clone, Copy)]
pub struct CommentAttribution<'a> {
    pub author_kind: ReviewAuthorKind,
    /// `Some` only for a PAT-authenticated write — `None` for a
    /// Keycloak-JWT-authenticated human, who has no grant row at all.
    pub grant_id: Option<Uuid>,
    pub grant_name: Option<&'a str>,
    /// The durable Agent Run this grant was minted for, when the grant
    /// is run-bound at all (`auth::pat::AgentScope::agent_run_id`) —
    /// `None` for an unscoped agent grant or a human caller.
    pub agent_run_id: Option<Uuid>,
}

/// `review-work-items` task 2.2 (design.md R1: "Ответ указывает root и
/// parent в том же обсуждении; цикл или чужой MR запрещены"): a reply's
/// own place in its discussion. `parent_id` is the comment it directly
/// replies to; `root_id` is that discussion's real root — resolved by
/// the caller (`apps/server::commit_comments::resolve_reply_to`) from
/// the parent's own `root_id` (or the parent's own id, when the parent
/// is itself a root), never computed inside the repository layer, so
/// the "same target as the parent" check (the concrete meaning of "чужой
/// MR запрещён") happens exactly once, in the one place that already
/// has both rows to compare.
#[derive(Debug, Clone, Copy)]
pub struct ReplyTo {
    pub parent_id: Uuid,
    pub root_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitComment {
    pub id: Uuid,
    pub repo_id: RepoId,
    /// `None` for a comment on a merge request (`mr_id` is `Some` then) —
    /// exactly one of the two is ever set, enforced by
    /// `commit_comment_target_pair_chk`.
    pub sha: Option<Oid>,
    pub mr_id: Option<Uuid>,
    pub author_subject: String,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
    pub category: Option<CommentCategory>,
    pub severity: Option<CommentSeverity>,
    pub review_state: Option<ReviewTaskState>,
    /// The diff anchor's own fields — see [`DiffAnchor`]. All `None`
    /// together for a comment with no diff anchor (every comment before
    /// `0119`, and every commit-only comment since).
    pub diff_base_sha: Option<Oid>,
    pub diff_head_sha: Option<Oid>,
    pub side: Option<DiffSide>,
    pub line_end: Option<i32>,
    /// The attribution fields — see [`CommentAttribution`]. All four
    /// `None` together for a comment with no recorded attribution
    /// (every comment before `0120`, and every comment posted through a
    /// path that hasn't been wired to build one yet).
    pub author_kind: Option<ReviewAuthorKind>,
    pub grant_id: Option<Uuid>,
    pub grant_name_snapshot: Option<String>,
    pub agent_run_id: Option<Uuid>,
    /// The reply-tree fields — see [`ReplyTo`]. Both `None` together for
    /// a root comment (every comment before `0121`, and every new
    /// top-level comment since); both `Some` together for a reply.
    pub parent_id: Option<Uuid>,
    pub root_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}
/// Returns whether a comment is an unresolved blocking review task.
///
/// A legacy issue row may have a missing `review_state` before the
/// migration/backfill has reached it; treating that value as `open` keeps
/// the merge gate fail-closed. The same predicate is used by REST, MCP and
/// the repository-level merge CAS so no policy path can silently diverge.
pub fn is_unresolved_blocking_review_task(comment: &CommitComment) -> bool {
    comment.category == Some(CommentCategory::Issue)
        && comment.severity == Some(CommentSeverity::Blocking)
        && matches!(comment.review_state, None | Some(ReviewTaskState::Open) | Some(ReviewTaskState::Addressed))
}

#[async_trait]
pub trait CommitCommentRepository: Send + Sync {
    /// `file_path`/`line` must both be `Some` or both `None` — enforced
    /// by the caller (`apps/server::commit_comments`, this module's own
    /// doc), not this trait method, matching how `merge_request`'s own
    /// state-machine rules live at the API layer, not as a database
    /// constraint doing double duty as business logic. Same for
    /// `severity` only accompanying `category = Some(Issue)` — the
    /// database enforces it too (`commit_comment_severity_only_for_issue_chk`),
    /// but a caller gets a named 400, not an opaque constraint violation.
    #[allow(clippy::too_many_arguments)]
    async fn create_comment(
        &self,
        id: Uuid,
        repo_id: RepoId,
        target: CommentTarget<'_>,
        author_subject: &str,
        body: &str,
        file_path: Option<&str>,
        line: Option<i32>,
        category: Option<CommentCategory>,
        severity: Option<CommentSeverity>,
        anchor: Option<DiffAnchor<'_>>,
        attribution: Option<CommentAttribution<'_>>,
        reply_to: Option<ReplyTo>,
    ) -> Result<CommitComment>;

    /// Oldest first — a comment thread's natural reading order.
    async fn list_comments(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CommitComment>>;

    /// The merge-request-anchored counterpart to [`Self::list_comments`],
    /// task 4.1's own addition -- oldest first, same reasoning.
    async fn list_comments_for_mr(&self, mr_id: Uuid) -> Result<Vec<CommitComment>>;

    /// One comment by id — `apps/server::commit_comments::resolve_reply_to`'s
    /// own lookup of a would-be parent, so it can check that parent's real
    /// target (`sha`/`mr_id`) before a reply is ever created against it.
    /// `Err(NotFound)` for an unknown id, the same convention every other
    /// single-row lookup in this codebase already uses.
    async fn get_comment(&self, id: Uuid) -> Result<CommitComment>;

    /// Resolves an obsolete AI review issue, preserving dismissed or already resolved states.
    async fn mark_superseded_review_task(&self, comment_id: Uuid, reason: &str) -> Result<()>;

    /// `review-work-items` task 2.2 (design.md R1: "Загрузка дерева
    /// ограничена/постранично"): one discussion's own replies, oldest
    /// first, `limit` at a time. `after` is the last reply's own
    /// `created_at` from the previous page — a caller with none yet
    /// passes `None` for the first page. Returns up to `limit` rows;
    /// fewer than `limit` (including zero) means there is no next page.
    /// The root itself is never included here — a caller already has it
    /// from whichever call surfaced this `root_id` in the first place
    /// (`list_comments`/`list_comments_for_mr`), matching design.md's own
    /// "the root's state is visible independent of loaded replies."
    async fn list_replies(&self, root_id: Uuid, after: Option<DateTime<Utc>>, limit: i64) -> Result<Vec<CommitComment>>;

    /// The total number of replies under `root_id`, regardless of how many
    /// have actually been paginated in — so a caller can show "3 of 41
    /// replies loaded" honestly instead of only ever knowing what it has
    /// fetched so far.
    async fn count_replies(&self, root_id: Uuid) -> Result<i64>;

    // Transition attribution and review fields form one atomic existing repository operation.
    #[allow(clippy::too_many_arguments)]
    async fn transition_review_task(&self, repo_id: RepoId, comment_id: Uuid, target: ReviewTaskState, actor_subject: &str, actor_kind: ReviewAuthorKind, agent_run_id: Option<Uuid>, category_after: Option<CommentCategory>, severity_after: Option<CommentSeverity>, reason: Option<&str>) -> Result<CommitComment>;
    async fn list_review_task_history(&self, repo_id: RepoId, comment_id: Uuid) -> Result<Vec<ReviewTaskHistory>>;
}

pub struct PostgresCommitCommentRepository {
    pool: PgPool,
}

impl PostgresCommitCommentRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// A real struct, not a tuple — `sqlx::FromRow`'s own blanket tuple impl
/// stops at a fixed arity well short of this table's 19 columns (found
/// live: `commit_comment_attribution_round_trips`'s own row would not
/// even compile against a 19-element tuple `Row`, `E0277` on
/// `FromRow`), while `#[derive(sqlx::FromRow)]` has no such limit.
#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    repo_id: Uuid,
    sha: Option<String>,
    mr_id: Option<Uuid>,
    author_subject: String,
    body: String,
    file_path: Option<String>,
    line: Option<i32>,
    category: Option<String>,
    severity: Option<String>,
    review_state: Option<String>,
    diff_base_sha: Option<String>,
    diff_head_sha: Option<String>,
    side: Option<String>,
    line_end: Option<i32>,
    author_kind: Option<String>,
    grant_id: Option<Uuid>,
    grant_name_snapshot: Option<String>,
    agent_run_id: Option<Uuid>,
    parent_id: Option<Uuid>,
    root_id: Option<Uuid>,
    created_at: DateTime<Utc>,
}

fn row_to_comment(row: Row) -> Result<CommitComment> {
    Ok(CommitComment {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        sha: row.sha.map(Oid::new).transpose()?,
        mr_id: row.mr_id,
        author_subject: row.author_subject,
        body: row.body,
        file_path: row.file_path,
        line: row.line,
        category: row.category.as_deref().map(CommentCategory::parse).transpose()?,
        severity: row.severity.as_deref().map(CommentSeverity::parse).transpose()?,
        review_state: row.review_state.as_deref().map(ReviewTaskState::parse).transpose()?,
        diff_base_sha: row.diff_base_sha.map(Oid::new).transpose()?,
        diff_head_sha: row.diff_head_sha.map(Oid::new).transpose()?,
        side: row.side.as_deref().map(DiffSide::parse).transpose()?,
        line_end: row.line_end,
        author_kind: row.author_kind.as_deref().map(ReviewAuthorKind::parse).transpose()?,
        grant_id: row.grant_id,
        grant_name_snapshot: row.grant_name_snapshot,
        agent_run_id: row.agent_run_id,
        parent_id: row.parent_id,
        root_id: row.root_id,
        created_at: row.created_at,
    })
}

const COMMENT_COLUMNS: &str = "id, repo_id, sha, mr_id, author_subject, body, file_path, line, category, severity, review_state, diff_base_sha, diff_head_sha, side, line_end, \
     author_kind, grant_id, grant_name_snapshot, agent_run_id, parent_id, root_id, created_at";

#[async_trait]
impl CommitCommentRepository for PostgresCommitCommentRepository {
    async fn create_comment(
        &self,
        id: Uuid,
        repo_id: RepoId,
        target: CommentTarget<'_>,
        author_subject: &str,
        body: &str,
        file_path: Option<&str>,
        line: Option<i32>,
        category: Option<CommentCategory>,
        severity: Option<CommentSeverity>,
        anchor: Option<DiffAnchor<'_>>,
        attribution: Option<CommentAttribution<'_>>,
        reply_to: Option<ReplyTo>,
    ) -> Result<CommitComment> {
        let (sha, mr_id): (Option<&str>, Option<Uuid>) = match target {
            CommentTarget::Commit(sha) => (Some(sha.as_str()), None),
            CommentTarget::MergeRequest(mr_id) => (None, Some(mr_id)),
        };
        let (diff_base_sha, diff_head_sha, side, line_end): (Option<&str>, Option<&str>, Option<&str>, Option<i32>) = match anchor {
            Some(a) => (Some(a.base_sha.as_str()), Some(a.head_sha.as_str()), Some(a.side.as_str()), a.line_end),
            None => (None, None, None, None),
        };
        let (author_kind, grant_id, grant_name, agent_run_id): (Option<&str>, Option<Uuid>, Option<&str>, Option<Uuid>) = match attribution {
            Some(a) => (Some(a.author_kind.as_str()), a.grant_id, a.grant_name, a.agent_run_id),
            None => (None, None, None, None),
        };
        let (parent_id, root_id): (Option<Uuid>, Option<Uuid>) = match reply_to {
            Some(r) => (Some(r.parent_id), Some(r.root_id)),
            None => (None, None),
        };
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let follow_up_task_id: Option<Uuid> = match (agent_run_id, mr_id, root_id) {
            (Some(run_id), Some(merge_request_id), Some(root_comment_id)) => sqlx::query_scalar(
                "SELECT task.id
                   FROM agent_run AS run
                   JOIN agent_task AS task ON task.id = run.agent_task_id
                   JOIN agent_task_review_link AS link
                     ON link.agent_task_id = task.id
                    AND link.merge_request_id = $2
                    AND link.comment_id = $3
                  WHERE run.id = $1
                    AND task.repo_id = $4
                    AND task.task_kind = 'review_follow_up'",
            )
            .bind(run_id)
            .bind(merge_request_id)
            .bind(root_comment_id)
            .bind(repo_id.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?,
            _ => None,
        };
        if let (Some(task_id), Some(root_comment_id)) = (follow_up_task_id, root_id) {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text || ':' || $2::text, 0))")
                .bind(task_id)
                .bind(root_comment_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
            let reply_columns = COMMENT_COLUMNS
                .split(", ")
                .map(|column| format!("reply.{column}"))
                .collect::<Vec<_>>()
                .join(", ");
            let existing: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {reply_columns}
                   FROM agent_task_review_link AS link
                   JOIN commit_comment AS reply ON reply.id = link.reply_comment_id
                  WHERE link.agent_task_id = $1 AND link.comment_id = $2",
            )))
            .bind(task_id)
            .bind(root_comment_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
            if let Some(existing) = existing {
                tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
                return row_to_comment(existing);
            }
        }
        let query = format!(
            "INSERT INTO commit_comment (id, repo_id, sha, mr_id, author_subject, body, file_path, line, category, severity, diff_base_sha, diff_head_sha, side, line_end, \
             author_kind, grant_id, grant_name_snapshot, agent_run_id, parent_id, root_id, review_state) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, CASE WHEN $9 = 'issue' THEN 'open' ELSE NULL END) \
             ON CONFLICT (id) DO NOTHING \
             RETURNING {COMMENT_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(repo_id.as_uuid())
            .bind(sha)
            .bind(mr_id)
            .bind(author_subject)
            .bind(body)
            .bind(file_path)
            .bind(line)
            .bind(category.map(|c| c.as_str()))
            .bind(severity.map(|s| s.as_str()))
            .bind(diff_base_sha)
            .bind(diff_head_sha)
            .bind(side)
            .bind(line_end)
            .bind(author_kind)
            .bind(grant_id)
            .bind(grant_name)
            .bind(agent_run_id)
            .bind(parent_id)
            .bind(root_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let row = match row {
            Some(row) => row,
            None => {
                let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE id = $1");
                let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(e.to_string()))?;
                let existing = row_to_comment(row)?;
                let same_target = existing.sha.as_ref().map(|oid| oid.as_str()) == sha && existing.mr_id == mr_id;
                let same_anchor = existing.diff_base_sha.as_ref().map(|oid| oid.as_str()) == diff_base_sha
                    && existing.diff_head_sha.as_ref().map(|oid| oid.as_str()) == diff_head_sha
                    && existing.side.map(|value| value.as_str()) == side && existing.line_end == line_end;
                let same_attribution = existing.author_kind == attribution.map(|value| value.author_kind)
                    && existing.grant_id == grant_id && existing.grant_name_snapshot.as_deref() == grant_name
                    && existing.agent_run_id == agent_run_id;
                if existing.repo_id != repo_id || !same_target || existing.author_subject != author_subject
                    || existing.body != body || existing.file_path.as_deref() != file_path || existing.line != line
                    || existing.category != category || existing.severity != severity || !same_anchor
                    || !same_attribution || existing.parent_id != parent_id || existing.root_id != root_id
                {
                    return Err(Error::Conflict(format!("comment id {id} already belongs to a different comment")));
                }
                tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
                return Ok(existing);
            }
        };

        if let (Some(task_id), Some(root_comment_id)) = (follow_up_task_id, root_id) {
            let updated = sqlx::query(
                "UPDATE agent_task_review_link SET reply_comment_id = $3
                  WHERE agent_task_id = $1 AND comment_id = $2 AND reply_comment_id IS NULL",
            )
            .bind(task_id)
            .bind(root_comment_id)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
            if updated.rows_affected() != 1 {
                return Err(Error::Conflict("review follow-up reply identity changed while posting".into()));
            }
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;

        row_to_comment(row)
    }

    async fn list_comments(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CommitComment>> {
        let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE repo_id = $1 AND sha = $2 ORDER BY created_at");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(sha.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_comment).collect()
    }

    async fn get_comment(&self, id: Uuid) -> Result<CommitComment> {
        let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE id = $1");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        let row = row.ok_or_else(|| Error::NotFound(format!("comment {id}")))?;
        row_to_comment(row)
    }

    async fn list_replies(&self, root_id: Uuid, after: Option<DateTime<Utc>>, limit: i64) -> Result<Vec<CommitComment>> {
        let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE root_id = $1 AND ($2::timestamptz IS NULL OR created_at > $2) ORDER BY created_at LIMIT $3");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(root_id)
            .bind(after)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_comment).collect()
    }

    async fn mark_superseded_review_task(&self, comment_id: Uuid, reason: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let previous: Option<String> = sqlx::query_scalar(
            "SELECT review_state FROM commit_comment WHERE id = $1 AND category = 'issue' FOR UPDATE",
        )
        .bind(comment_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        .flatten();
        let Some(previous) = previous else {
            tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
            return Ok(());
        };
        if !matches!(previous.as_str(), "open" | "addressed") {
            tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
            return Ok(());
        }
        sqlx::query("UPDATE commit_comment SET review_state = 'resolved' WHERE id = $1")
            .bind(comment_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("INSERT INTO commit_comment_review_history (id, comment_id, from_state, to_state, actor_subject, reason) VALUES ($1, $2, $3, 'resolved', 'ai-review', $4)")
            .bind(Uuid::new_v4())
            .bind(comment_id)
            .bind(previous)
            .bind(reason)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn count_replies(&self, root_id: Uuid) -> Result<i64> {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM commit_comment WHERE root_id = $1").bind(root_id).fetch_one(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(count)
    }

    async fn list_comments_for_mr(&self, mr_id: Uuid) -> Result<Vec<CommitComment>> {
        let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE mr_id = $1 ORDER BY created_at");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(mr_id).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_comment).collect()
    }

    async fn transition_review_task(&self, repo_id: RepoId, comment_id: Uuid, target: ReviewTaskState, actor_subject: &str, actor_kind: ReviewAuthorKind, agent_run_id: Option<Uuid>, category_after: Option<CommentCategory>, severity_after: Option<CommentSeverity>, reason: Option<&str>) -> Result<CommitComment> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE id = $1 AND repo_id = $2 FOR UPDATE");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(comment_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?.ok_or_else(|| Error::NotFound(format!("comment {comment_id}")))?;
        let comment = row_to_comment(row)?;
        let category = category_after.or(comment.category);
        let severity = if category_after.is_some() && category != Some(CommentCategory::Issue) {
            None
        } else {
            severity_after.or(comment.severity)
        };
        if target == ReviewTaskState::Dismissed && reason.map(str::trim).filter(|value| !value.is_empty()).is_none() {
            return Err(Error::InvalidInput("dismissing a review task requires a non-empty reason".to_string()));
        }
        if target == ReviewTaskState::Addressed
            && comment.review_state == Some(target)
            && comment.category == category
            && comment.severity == severity
        {
            tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
            return Ok(comment);
        }
        validate_review_task_transition(&comment, actor_subject, actor_kind, target, category, severity)?;
        let actor_identity_id = if actor_kind == ReviewAuthorKind::Agent {
            match agent_run_id {
                Some(run_id) => sqlx::query_scalar::<_, Option<Uuid>>("SELECT agent_identity_id FROM agent_run WHERE id = $1")
                    .bind(run_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?.flatten(),
                None => None,
            }
        } else { None };
        if target == ReviewTaskState::Resolved {
            let presenter: Option<(String, Option<String>, Option<Uuid>)> = sqlx::query_as("SELECT actor_subject, actor_kind, agent_identity_id FROM commit_comment_review_history WHERE comment_id = $1 AND to_state = 'addressed' ORDER BY created_at DESC, id DESC LIMIT 1")
                .bind(comment_id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            if let Some((subject, kind, presenter_identity)) = presenter {
                let same_verified_agent = presenter_identity.is_some() && presenter_identity == actor_identity_id;
                let unresolved_agent_identity = presenter_identity.is_none()
                    && kind.as_deref() == Some(ReviewAuthorKind::Agent.as_str())
                    && actor_kind == ReviewAuthorKind::Agent;
                let same_legacy_actor = presenter_identity.is_none() && actor_identity_id.is_none()
                    && subject == actor_subject && kind.as_deref() == Some(actor_kind.as_str());
                let unverified_agent_acceptance = actor_kind == ReviewAuthorKind::Agent && actor_identity_id.is_none();
                if same_verified_agent || unresolved_agent_identity || same_legacy_actor || unverified_agent_acceptance {
                    return Err(Error::Forbidden("the fixer identity cannot resolve its own addressed review task; a different verified agent or a person must".to_string()));
                }
            }
        }
        let state = if category == Some(CommentCategory::Issue) { Some(target.as_str()) } else { None };
        let update = format!("UPDATE commit_comment SET category = $1, severity = $2, review_state = $3 WHERE id = $4 AND repo_id = $5 RETURNING {COMMENT_COLUMNS}");
        let updated: Row = sqlx::query_as(sqlx::AssertSqlSafe(update)).bind(category.map(|v| v.as_str())).bind(severity.map(|v| v.as_str())).bind(state).bind(comment_id).bind(repo_id.as_uuid()).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("INSERT INTO commit_comment_review_history (id, comment_id, from_state, to_state, actor_subject, actor_kind, agent_run_id, agent_identity_id, reason, category_before, category_after, severity_before, severity_after) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)")
            .bind(Uuid::new_v4()).bind(comment_id).bind(comment.review_state.map(|v| v.as_str())).bind(target.as_str()).bind(actor_subject).bind(Some(actor_kind.as_str())).bind(agent_run_id).bind(actor_identity_id).bind(reason)
            .bind(comment.category.map(|v| v.as_str())).bind(category.map(|v| v.as_str())).bind(comment.severity.map(|v| v.as_str())).bind(severity.map(|v| v.as_str()))
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        row_to_comment(updated)
    }

    async fn list_review_task_history(&self, repo_id: RepoId, comment_id: Uuid) -> Result<Vec<ReviewTaskHistory>> {
        #[derive(sqlx::FromRow)] struct HistoryRow { id: Uuid, comment_id: Uuid, from_state: Option<String>, to_state: String, actor_subject: String, actor_kind: Option<String>, agent_run_id: Option<Uuid>, agent_identity_id: Option<Uuid>, reason: Option<String>, category_before: Option<String>, category_after: Option<String>, severity_before: Option<String>, severity_after: Option<String>, created_at: DateTime<Utc> }
        let rows: Vec<HistoryRow> = sqlx::query_as("SELECT h.id, h.comment_id, h.from_state, h.to_state, h.actor_subject, h.actor_kind, h.agent_run_id, h.agent_identity_id, h.reason, h.category_before, h.category_after, h.severity_before, h.severity_after, h.created_at FROM commit_comment_review_history h JOIN commit_comment c ON c.id = h.comment_id WHERE c.repo_id = $1 AND h.comment_id = $2 ORDER BY h.created_at, h.id").bind(repo_id.as_uuid()).bind(comment_id).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(|row| Ok(ReviewTaskHistory {
            id: row.id, comment_id: row.comment_id, from_state: row.from_state.as_deref().map(ReviewTaskState::parse).transpose()?, to_state: ReviewTaskState::parse(&row.to_state)?, actor_subject: row.actor_subject, actor_kind: row.actor_kind.as_deref().map(ReviewAuthorKind::parse).transpose()?, agent_run_id: row.agent_run_id, agent_identity_id: row.agent_identity_id, reason: row.reason, category_before: row.category_before.as_deref().map(CommentCategory::parse).transpose()?, category_after: row.category_after.as_deref().map(CommentCategory::parse).transpose()?, severity_before: row.severity_before.as_deref().map(CommentSeverity::parse).transpose()?, severity_after: row.severity_after.as_deref().map(CommentSeverity::parse).transpose()?, created_at: row.created_at,
        })).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        repo_id
    }

    async fn make_mr(pool: &PgPool, repo_id: RepoId) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) \
             VALUES ($1, $2, 'main', $2, 'feature', 'Title', 'alice')",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        id
    }

    /// A real `personal_access_token` row — `grant_id`'s own FK requires
    /// one to exist, matching `make_repo`/`make_mr`'s identical "insert
    /// a real row, not a bare id" convention for every other foreign key
    /// this test module exercises.
    async fn make_pat(pool: &PgPool, subject: &str, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO personal_access_token (id, subject, name, token_hash, kind) VALUES ($1, $2, $3, 'unused-in-this-test', 'agent')")
            .bind(id)
            .bind(subject)
            .bind(name)
            .execute(pool)
            .await
            .unwrap();
        id
    }

    /// A real `agent_run` row — `agent_run_id`'s own FK requires one to
    /// exist, same reasoning as [`make_pat`].
    async fn make_agent_run(pool: &PgPool, repo_id: RepoId, subject: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness) VALUES ($1, $2, $3, 'agent', 'claude')")
            .bind(id)
            .bind(repo_id.as_uuid())
            .bind(subject)
            .execute(pool)
            .await
            .unwrap();
        id
    }

    fn a_sha() -> Oid {
        Oid::new("a".repeat(40)).unwrap()
    }

    #[tokio::test]
    async fn create_general_comment_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let created = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "alice", "looks good", None, None, None, None, None, None, None).await.unwrap();
        assert_eq!(created.body, "looks good");
        assert!(created.file_path.is_none());
        assert!(created.line.is_none());
        assert_eq!(created.sha, Some(sha.clone()));
        assert!(created.mr_id.is_none());

        let listed = repo.list_comments(repo_id, &sha).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn an_inline_comment_carries_its_file_and_line() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let created =
            repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "alice", "typo here", Some("src/main.rs"), Some(42), None, None, None, None, None).await.unwrap();
        assert_eq!(created.file_path.as_deref(), Some("src/main.rs"));
        assert_eq!(created.line, Some(42));
    }

    #[tokio::test]
    async fn comments_list_oldest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let first = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "alice", "first", None, None, None, None, None, None, None).await.unwrap();
        let second = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "bob", "second", None, None, None, None, None, None, None).await.unwrap();

        let listed = repo.list_comments(repo_id, &sha).await.unwrap();
        assert_eq!(listed, vec![first, second]);
    }

    #[tokio::test]
    async fn comments_are_scoped_to_their_own_repo_and_sha() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = make_repo(&pool).await;
        let repo_b = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha1 = a_sha();
        let sha2 = Oid::new("b".repeat(40)).unwrap();

        repo.create_comment(Uuid::new_v4(), repo_a, CommentTarget::Commit(&sha1), "alice", "on repo_a/sha1", None, None, None, None, None, None, None).await.unwrap();
        repo.create_comment(Uuid::new_v4(), repo_a, CommentTarget::Commit(&sha2), "alice", "on repo_a/sha2", None, None, None, None, None, None, None).await.unwrap();
        repo.create_comment(Uuid::new_v4(), repo_b, CommentTarget::Commit(&sha1), "alice", "on repo_b/sha1", None, None, None, None, None, None, None).await.unwrap();

        let listed = repo.list_comments(repo_a, &sha1).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].body, "on repo_a/sha1");
    }

    #[tokio::test]
    async fn a_comment_on_a_merge_request_round_trips_and_has_no_sha() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let created = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "please split this up", None, None, None, None, None, None, None).await.unwrap();
        assert!(created.sha.is_none());
        assert_eq!(created.mr_id, Some(mr_id));

        let listed = repo.list_comments_for_mr(mr_id).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn a_comment_can_carry_a_diff_anchor_and_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let base_sha = a_sha();
        let head_sha = Oid::new("b".repeat(40)).unwrap();

        let anchor = DiffAnchor { base_sha: &base_sha, head_sha: &head_sha, side: DiffSide::New, line_end: Some(44) };
        let created = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                CommentTarget::MergeRequest(mr_id),
                "alice",
                "this whole block needs a null check",
                Some("src/main.rs"),
                Some(42),
                None,
                None,
                Some(anchor),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(created.diff_base_sha, Some(base_sha));
        assert_eq!(created.diff_head_sha, Some(head_sha));
        assert_eq!(created.side, Some(DiffSide::New));
        assert_eq!(created.line, Some(42));
        assert_eq!(created.line_end, Some(44));

        let listed = repo.list_comments_for_mr(mr_id).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn the_database_itself_refuses_a_diff_anchor_paired_with_a_commit_target_instead_of_mr_id() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;

        // A commit-only comment (sha set, mr_id NULL) trying to also carry
        // a diff anchor -- a lone commit has no second side to diff it
        // against, and `commit_comment_diff_anchor_chk` requires mr_id
        // whenever the anchor fields are set.
        let result = sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, file_path, line, diff_base_sha, diff_head_sha, side) \
             VALUES ($1, $2, $3, 'alice', 'x', 'f.txt', 1, $4, $5, 'new')",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind("a".repeat(40))
        .bind("a".repeat(40))
        .bind("b".repeat(40))
        .execute(&pool)
        .await;
        assert!(result.is_err(), "a diff anchor on a commit-only (mr_id NULL) comment should violate commit_comment_diff_anchor_chk");
    }

    #[tokio::test]
    async fn the_database_itself_refuses_an_unknown_side_and_a_line_end_before_line() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;

        let bad_side = sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, file_path, line, diff_base_sha, diff_head_sha, side) \
             VALUES ($1, $2, $3, 'alice', 'x', 'f.txt', 1, $4, $5, 'sideways')",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind("a".repeat(40))
        .bind("b".repeat(40))
        .execute(&pool)
        .await;
        assert!(bad_side.is_err(), "side must be old or new");

        let bad_range = sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, file_path, line, line_end, diff_base_sha, diff_head_sha, side) \
             VALUES ($1, $2, $3, 'alice', 'x', 'f.txt', 10, 5, $4, $5, 'new')",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind("a".repeat(40))
        .bind("b".repeat(40))
        .execute(&pool)
        .await;
        assert!(bad_range.is_err(), "line_end below line should violate commit_comment_line_end_chk");
    }

    #[tokio::test]
    async fn a_comment_carries_category_and_severity_only_together_with_issue() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let plain = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "nice", None, None, Some(CommentCategory::Comment), None, None, None, None).await.unwrap();
        assert_eq!(plain.category, Some(CommentCategory::Comment));
        assert!(plain.severity.is_none());

        let issue = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                CommentTarget::MergeRequest(mr_id),
                "alice",
                "this will panic on empty input",
                None,
                None,
                Some(CommentCategory::Issue),
                Some(CommentSeverity::Blocking),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(issue.category, Some(CommentCategory::Issue));
        assert_eq!(issue.severity, Some(CommentSeverity::Blocking));
    }

    #[tokio::test]
    async fn the_database_itself_refuses_severity_without_issue_and_a_target_without_exactly_one_of_sha_or_mr_id() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;

        // severity without category = issue.
        let bad_severity = sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, severity) VALUES ($1, $2, $3, 'alice', 'x', 'blocking')",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind("a".repeat(40))
        .execute(&pool)
        .await;
        assert!(bad_severity.is_err(), "severity without category = issue should violate commit_comment_severity_only_for_issue_chk");

        // category = issue without severity.
        let bad_category = sqlx::query("INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, category) VALUES ($1, $2, $3, 'alice', 'x', 'issue')")
            .bind(Uuid::new_v4())
            .bind(repo_id.as_uuid())
            .bind("a".repeat(40))
            .execute(&pool)
            .await;
        assert!(bad_category.is_err(), "category = issue without severity should violate commit_comment_severity_only_for_issue_chk");

        // neither sha nor mr_id.
        let neither = sqlx::query("INSERT INTO commit_comment (id, repo_id, author_subject, body) VALUES ($1, $2, 'alice', 'x')")
            .bind(Uuid::new_v4())
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await;
        assert!(neither.is_err(), "neither sha nor mr_id should violate commit_comment_target_pair_chk");
    }

    #[tokio::test]
    async fn a_comment_with_no_attribution_round_trips_as_none() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let created = repo
            .create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "no attribution recorded here", None, None, None, None, None, None, None)
            .await
            .unwrap();
        assert!(created.author_kind.is_none());
        assert!(created.grant_id.is_none());
        assert!(created.grant_name_snapshot.is_none());
        assert!(created.agent_run_id.is_none());
    }

    #[tokio::test]
    async fn an_agent_comment_carries_its_grant_and_run_attribution_and_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let grant_id = make_pat(&pool, "agent-owner", "review-bot").await;
        let agent_run_id = make_agent_run(&pool, repo_id, "agent-owner").await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let attribution = CommentAttribution { author_kind: ReviewAuthorKind::Agent, grant_id: Some(grant_id), grant_name: Some("review-bot"), agent_run_id: Some(agent_run_id) };
        let created = repo
            .create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "agent-owner", "found a real issue here", None, None, None, None, None, Some(attribution), None)
            .await
            .unwrap();
        assert_eq!(created.author_kind, Some(ReviewAuthorKind::Agent));
        assert_eq!(created.grant_id, Some(grant_id));
        assert_eq!(created.grant_name_snapshot.as_deref(), Some("review-bot"));
        assert_eq!(created.agent_run_id, Some(agent_run_id));

        let listed = repo.list_comments_for_mr(mr_id).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    /// design.md "Проверки": "два агента одного владельца" -- two agent
    /// grants owned by the same human (`author_subject` identical, the
    /// literal reason `author_subject` alone can never distinguish them)
    /// must still be told apart by their own recorded grant identity.
    #[tokio::test]
    async fn two_grants_of_the_same_owner_are_distinguishable_by_their_own_attribution() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let owner = "alice";
        let grant_one = make_pat(&pool, owner, "lint-agent").await;
        let grant_two = make_pat(&pool, owner, "security-review-agent").await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let from_first = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                CommentTarget::MergeRequest(mr_id),
                owner,
                "from the linting grant",
                None,
                None,
                None,
                None,
                None,
                Some(CommentAttribution { author_kind: ReviewAuthorKind::Agent, grant_id: Some(grant_one), grant_name: Some("lint-agent"), agent_run_id: None }),
                None,
            )
            .await
            .unwrap();
        let from_second = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                CommentTarget::MergeRequest(mr_id),
                owner,
                "from the security-review grant",
                None,
                None,
                None,
                None,
                None,
                Some(CommentAttribution { author_kind: ReviewAuthorKind::Agent, grant_id: Some(grant_two), grant_name: Some("security-review-agent"), agent_run_id: None }),
                None,
            )
            .await
            .unwrap();

        // Same owner, same author_subject -- the entire point of this
        // scenario -- but a real, distinct grant identity each.
        assert_eq!(from_first.author_subject, from_second.author_subject);
        assert_ne!(from_first.grant_id, from_second.grant_id);
        assert_ne!(from_first.grant_name_snapshot, from_second.grant_name_snapshot);
    }

    #[tokio::test]
    async fn addressed_fixer_identity_survives_new_runs_and_distinguishes_shared_subjects() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let first_identity = Uuid::new_v4();
        let second_identity = Uuid::new_v4();
        let first_run = make_agent_run(&pool, repo_id, "shared-subject").await;
        let retry_run = make_agent_run(&pool, repo_id, "shared-subject").await;
        let second_agent_run = make_agent_run(&pool, repo_id, "shared-subject").await;
        for (run_id, identity_id) in [(first_run, first_identity), (retry_run, first_identity), (second_agent_run, second_identity)] {
            sqlx::query("UPDATE agent_run SET agent_identity_id = $1 WHERE id = $2").bind(identity_id).bind(run_id).execute(&pool).await.unwrap();
        }
        let repo = PostgresCommitCommentRepository::new(pool);
        let issue = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "issue-author", "fix this", None, None,
            Some(CommentCategory::Issue), Some(CommentSeverity::Major), None, None, None).await.unwrap();
        repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Addressed, "shared-subject", ReviewAuthorKind::Agent,
            Some(first_run), None, None, Some("fixed at sha")).await.unwrap();
        let same_agent_new_run = repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Resolved, "shared-subject", ReviewAuthorKind::Agent,
            Some(retry_run), None, None, Some("same fixer")).await.expect_err("a fresh Run of the same agent is not independent");
        assert!(matches!(same_agent_new_run, Error::Forbidden(_)));
        repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Resolved, "shared-subject", ReviewAuthorKind::Agent,
            Some(second_agent_run), None, None, Some("independent verified fixer")).await.expect("a distinct verified agent with the same subject can accept the fix");
        let history = repo.list_review_task_history(repo_id, issue.id).await.unwrap();
        let addressed = history.iter().find(|entry| entry.to_state == ReviewTaskState::Addressed).unwrap();
        assert_eq!(addressed.agent_identity_id, Some(first_identity));
    }

    /// REQ-APA-009 (migration 0136): a comment keeps its grant's name after the grant row is gone
    /// and `grant_id` is cleared, so a snapshot without a grant is the retained attribution; a
    /// grant without its name snapshot is still refused.
    #[tokio::test]
    async fn the_database_keeps_a_grant_name_snapshot_without_a_grant_id_but_refuses_a_grant_without_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;

        let name_without_grant = sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, author_kind, grant_name_snapshot) VALUES ($1, $2, $3, 'alice', 'x', 'agent', 'orphan-name')",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .execute(&pool)
        .await;
        assert!(name_without_grant.is_ok(), "a snapshot must outlive its revoked grant: {name_without_grant:?}");

        let grant_without_name = sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, author_kind, grant_id) VALUES ($1, $2, $3, 'alice', 'x', 'agent', $4)",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await;
        assert!(grant_without_name.is_err(), "a grant_id with no grant_name_snapshot should violate commit_comment_grant_snapshot_chk");
    }

    /// `review-work-items` task 2.2 (design.md R1): a root comment's own
    /// `parent_id`/`root_id` stay `None`, and a reply to it records that
    /// root's own id as its `root_id` -- the base case every deeper reply
    /// chain (below) builds on.
    #[tokio::test]
    async fn a_reply_records_its_parent_and_resolves_the_roots_own_id_as_root_id() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let root = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "root comment", None, None, None, None, None, None, None).await.unwrap();
        assert!(root.parent_id.is_none());
        assert!(root.root_id.is_none());

        let reply = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                CommentTarget::MergeRequest(mr_id),
                "bob",
                "a reply",
                None,
                None,
                None,
                None,
                None,
                None,
                Some(ReplyTo { parent_id: root.id, root_id: root.id }),
            )
            .await
            .unwrap();
        assert_eq!(reply.parent_id, Some(root.id));
        assert_eq!(reply.root_id, Some(root.id));
    }

    /// A reply to a reply still resolves to the same, single, flat root --
    /// exactly `commit_comment::ReplyTo`'s own doc: "a reader can always
    /// find 'which discussion does this belong to' ... with a single
    /// indexed lookup, never a recursive walk up parent_id." Building the
    /// second reply's `ReplyTo` here uses the first reply's own `root_id`
    /// (not its `id`), mirroring exactly how a real caller
    /// (`apps/server::commit_comments::resolve_reply_to`) would resolve it.
    #[tokio::test]
    async fn a_reply_to_a_reply_resolves_to_the_same_flat_root() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let root = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "root", None, None, None, None, None, None, None).await.unwrap();
        let reply_one = repo
            .create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "bob", "first reply", None, None, None, None, None, None, Some(ReplyTo { parent_id: root.id, root_id: root.id }))
            .await
            .unwrap();
        let reply_two = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                CommentTarget::MergeRequest(mr_id),
                "carol",
                "reply to the reply",
                None,
                None,
                None,
                None,
                None,
                None,
                Some(ReplyTo { parent_id: reply_one.id, root_id: reply_one.root_id.unwrap() }),
            )
            .await
            .unwrap();
        assert_eq!(reply_two.parent_id, Some(reply_one.id));
        assert_eq!(reply_two.root_id, Some(root.id));
    }

    /// The database itself refuses the one degenerate cycle case
    /// construction alone doesn't rule out: a caller naming its own
    /// freshly-generated id as its own parent in the same INSERT --
    /// `commit_comment_parent_not_self_chk`.
    #[tokio::test]
    async fn the_database_itself_refuses_a_comment_naming_itself_as_its_own_parent() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let id = Uuid::new_v4();

        let result = sqlx::query("INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, parent_id, root_id) VALUES ($1, $2, $3, 'alice', 'x', $1, $1)")
            .bind(id)
            .bind(repo_id.as_uuid())
            .bind(mr_id)
            .execute(&pool)
            .await;
        assert!(result.is_err(), "a comment naming itself as its own parent should violate commit_comment_parent_not_self_chk");
    }

    /// `commit_comment_reply_pair_chk`: `parent_id` and `root_id` are set
    /// together or not at all -- never one without the other.
    #[tokio::test]
    async fn the_database_itself_refuses_parent_id_and_root_id_set_independently() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let root_id = Uuid::new_v4();
        sqlx::query("INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body) VALUES ($1, $2, $3, 'alice', 'root')")
            .bind(root_id)
            .bind(repo_id.as_uuid())
            .bind(mr_id)
            .execute(&pool)
            .await
            .unwrap();

        let parent_without_root = sqlx::query("INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, parent_id) VALUES ($1, $2, $3, 'alice', 'x', $4)")
            .bind(Uuid::new_v4())
            .bind(repo_id.as_uuid())
            .bind(mr_id)
            .bind(root_id)
            .execute(&pool)
            .await;
        assert!(parent_without_root.is_err(), "parent_id without root_id should violate commit_comment_reply_pair_chk");

        let root_without_parent = sqlx::query("INSERT INTO commit_comment (id, repo_id, mr_id, author_subject, body, root_id) VALUES ($1, $2, $3, 'alice', 'x', $4)")
            .bind(Uuid::new_v4())
            .bind(repo_id.as_uuid())
            .bind(mr_id)
            .bind(root_id)
            .execute(&pool)
            .await;
        assert!(root_without_parent.is_err(), "root_id without parent_id should violate commit_comment_reply_pair_chk");
    }

    /// `list_replies`/`count_replies` (design.md R1's own pagination
    /// requirement): the root itself is never included, replies come back
    /// oldest first, `limit` bounds the page, and `count_replies` reports
    /// the true total regardless of how much has been paginated in.
    #[tokio::test]
    async fn list_replies_paginates_oldest_first_and_excludes_the_root() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let root = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "root", None, None, None, None, None, None, None).await.unwrap();
        let mut replies = Vec::new();
        for n in 0..3 {
            let reply = repo
                .create_comment(
                    Uuid::new_v4(),
                    repo_id,
                    CommentTarget::MergeRequest(mr_id),
                    "bob",
                    &format!("reply {n}"),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(ReplyTo { parent_id: root.id, root_id: root.id }),
                )
                .await
                .unwrap();
            replies.push(reply);
        }

        assert_eq!(repo.count_replies(root.id).await.unwrap(), 3);

        let first_page = repo.list_replies(root.id, None, 2).await.unwrap();
        assert_eq!(first_page, vec![replies[0].clone(), replies[1].clone()]);
        assert!(first_page.iter().all(|r| r.id != root.id));

        let second_page = repo.list_replies(root.id, Some(first_page[1].created_at), 2).await.unwrap();
        assert_eq!(second_page, vec![replies[2].clone()]);
    }

    /// `get_comment` -- the lookup `apps/server::commit_comments::resolve_reply_to`
    /// uses to check a would-be parent's own target before a reply is ever
    /// created against it.
    #[tokio::test]
    async fn get_comment_round_trips_by_id_and_errors_on_an_unknown_id() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);

        let created = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "hello", None, None, None, None, None, None, None).await.unwrap();
        let fetched = repo.get_comment(created.id).await.unwrap();
        assert_eq!(fetched, created);

        let err = repo.get_comment(Uuid::new_v4()).await;
        assert!(err.is_err(), "an unknown id should error, not silently return a default");
    }
    #[tokio::test]
    async fn review_task_lifecycle_keeps_addressed_separate_and_records_rejection_evidence() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let issue = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "this blocks the release", Some("src/lib.rs"), Some(1), Some(CommentCategory::Issue), Some(CommentSeverity::Blocking), None, None, None).await.unwrap();
        assert_eq!(issue.review_state, Some(ReviewTaskState::Open));
        let addressed = repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Addressed, "alice", ReviewAuthorKind::Human, None, None, None, Some("fixed in the next commit")).await.unwrap();
        assert_eq!(addressed.review_state, Some(ReviewTaskState::Addressed));
        assert_eq!(addressed.severity, Some(CommentSeverity::Blocking));
        let own_resolve = repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Resolved, "alice", ReviewAuthorKind::Human, None, None, None, Some("looks good")).await;
        assert!(matches!(own_resolve, Err(Error::Forbidden(_))), "the presenter must not accept their own fix");
        let downgrade = repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Resolved, "reviewer", ReviewAuthorKind::Human, None, Some(CommentCategory::Issue), Some(CommentSeverity::Major), Some("weakened")).await;
        assert!(matches!(downgrade, Err(Error::InvalidInput(_)) | Err(Error::Forbidden(_))), "blocking cannot be weakened while accepting");
        let missing_reason = repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Dismissed, "reviewer", ReviewAuthorKind::Human, None, None, None, Some("   ")).await;
        assert!(matches!(missing_reason, Err(Error::InvalidInput(_))), "dismissal must carry a reason");
        let dismissed = repo.transition_review_task(repo_id, issue.id, ReviewTaskState::Dismissed, "reviewer", ReviewAuthorKind::Human, None, None, None, Some("accepted risk; tracked separately")).await.unwrap();
        assert_eq!(dismissed.review_state, Some(ReviewTaskState::Dismissed));
        let history = repo.list_review_task_history(repo_id, issue.id).await.unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].to_state, ReviewTaskState::Addressed);
        assert_eq!(history[1].to_state, ReviewTaskState::Dismissed);
        assert_eq!(history[1].reason.as_deref(), Some("accepted risk; tracked separately"));
    }
    #[tokio::test]
    async fn human_issue_author_can_accept_agent_fix_and_recover_their_own_task() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let issue = repo.create_comment(
            Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id),
            "alice", "blocking review recovery", None, None,
            Some(CommentCategory::Issue), Some(CommentSeverity::Blocking),
            None, None, None,
        ).await.unwrap();

        // The agent and its human owner share a subject, but human acceptance
        // is distinct from the agent presenting its fix.
        let addressed = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Addressed, "alice",
            ReviewAuthorKind::Agent, None, None, None, Some("fix presented"),
        ).await.unwrap();
        assert!(is_unresolved_blocking_review_task(&addressed));
        let self_accept = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Resolved, "alice",
            ReviewAuthorKind::Agent, None, None, None, None,
        ).await;
        assert!(matches!(self_accept, Err(Error::Forbidden(_))));
        let agent_dismiss = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Dismissed, "review-agent",
            ReviewAuthorKind::Agent, None, None, None, Some("ignore"),
        ).await;
        assert!(matches!(agent_dismiss, Err(Error::Forbidden(_))));
        let downgrade = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Resolved, "alice",
            ReviewAuthorKind::Human, None, None, Some(CommentSeverity::Major), None,
        ).await;
        assert!(matches!(downgrade, Err(Error::Forbidden(_))));
        let resolved = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Resolved, "alice",
            ReviewAuthorKind::Human, None, None, None, Some("fix accepted"),
        ).await.expect("a human may accept an agent fix on their own issue");
        assert!(!is_unresolved_blocking_review_task(&resolved));

        repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Open, "alice",
            ReviewAuthorKind::Human, None, None, None, Some("regression"),
        ).await.expect("the human issue author may reopen");
        let missing_reason = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Dismissed, "alice",
            ReviewAuthorKind::Human, None, None, None, Some("  "),
        ).await;
        assert!(matches!(missing_reason, Err(Error::InvalidInput(_))));
        let dismissed = repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Dismissed, "alice",
            ReviewAuthorKind::Human, None, None, None, Some("accepted risk"),
        ).await.expect("the human issue author may dismiss an open issue");
        assert!(!is_unresolved_blocking_review_task(&dismissed));
        repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Open, "alice",
            ReviewAuthorKind::Human, None, None, None, Some("retry"),
        ).await.unwrap();
        repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Addressed, "alice",
            ReviewAuthorKind::Agent, None, None, None, Some("second fix"),
        ).await.unwrap();
        repo.transition_review_task(
            repo_id, issue.id, ReviewTaskState::Dismissed, "alice",
            ReviewAuthorKind::Human, None, None, None, Some("different solution"),
        ).await.expect("the human issue author may dismiss an addressed issue");

        let history = repo.list_review_task_history(repo_id, issue.id).await.unwrap();
        assert_eq!(history.iter().map(|event| event.to_state).collect::<Vec<_>>(), vec![
            ReviewTaskState::Addressed, ReviewTaskState::Resolved,
            ReviewTaskState::Open, ReviewTaskState::Dismissed,
            ReviewTaskState::Open, ReviewTaskState::Addressed, ReviewTaskState::Dismissed,
        ]);
        assert_eq!(history[0].actor_kind, Some(ReviewAuthorKind::Agent));
        assert_eq!(history[1].actor_kind, Some(ReviewAuthorKind::Human));
        assert_eq!(history[1].actor_subject, "alice");
        assert_eq!(history[3].reason.as_deref(), Some("accepted risk"));
    }


}
