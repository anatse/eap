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
    /// The diff anchor's own fields — see [`DiffAnchor`]. All `None`
    /// together for a comment with no diff anchor (every comment before
    /// `0119`, and every commit-only comment since).
    pub diff_base_sha: Option<Oid>,
    pub diff_head_sha: Option<Oid>,
    pub side: Option<DiffSide>,
    pub line_end: Option<i32>,
    pub created_at: DateTime<Utc>,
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
    ) -> Result<CommitComment>;

    /// Oldest first — a comment thread's natural reading order.
    async fn list_comments(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CommitComment>>;

    /// The merge-request-anchored counterpart to [`Self::list_comments`],
    /// task 4.1's own addition -- oldest first, same reasoning.
    async fn list_comments_for_mr(&self, mr_id: Uuid) -> Result<Vec<CommitComment>>;
}

pub struct PostgresCommitCommentRepository {
    pool: PgPool,
}

impl PostgresCommitCommentRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type Row = (
    Uuid,
    Uuid,
    Option<String>,
    Option<Uuid>,
    String,
    String,
    Option<String>,
    Option<i32>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i32>,
    DateTime<Utc>,
);

fn row_to_comment(row: Row) -> Result<CommitComment> {
    Ok(CommitComment {
        id: row.0,
        repo_id: RepoId::new(row.1),
        sha: row.2.map(Oid::new).transpose()?,
        mr_id: row.3,
        author_subject: row.4,
        body: row.5,
        file_path: row.6,
        line: row.7,
        category: row.8.as_deref().map(CommentCategory::parse).transpose()?,
        severity: row.9.as_deref().map(CommentSeverity::parse).transpose()?,
        diff_base_sha: row.10.map(Oid::new).transpose()?,
        diff_head_sha: row.11.map(Oid::new).transpose()?,
        side: row.12.as_deref().map(DiffSide::parse).transpose()?,
        line_end: row.13,
        created_at: row.14,
    })
}

const COMMENT_COLUMNS: &str =
    "id, repo_id, sha, mr_id, author_subject, body, file_path, line, category, severity, diff_base_sha, diff_head_sha, side, line_end, created_at";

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
    ) -> Result<CommitComment> {
        let (sha, mr_id): (Option<&str>, Option<Uuid>) = match target {
            CommentTarget::Commit(sha) => (Some(sha.as_str()), None),
            CommentTarget::MergeRequest(mr_id) => (None, Some(mr_id)),
        };
        let (diff_base_sha, diff_head_sha, side, line_end): (Option<&str>, Option<&str>, Option<&str>, Option<i32>) = match anchor {
            Some(a) => (Some(a.base_sha.as_str()), Some(a.head_sha.as_str()), Some(a.side.as_str()), a.line_end),
            None => (None, None, None, None),
        };
        let query = format!(
            "INSERT INTO commit_comment (id, repo_id, sha, mr_id, author_subject, body, file_path, line, category, severity, diff_base_sha, diff_head_sha, side, line_end) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             RETURNING {COMMENT_COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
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
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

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

    async fn list_comments_for_mr(&self, mr_id: Uuid) -> Result<Vec<CommitComment>> {
        let query = format!("SELECT {COMMENT_COLUMNS} FROM commit_comment WHERE mr_id = $1 ORDER BY created_at");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(mr_id).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_comment).collect()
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

    fn a_sha() -> Oid {
        Oid::new("a".repeat(40)).unwrap()
    }

    #[tokio::test]
    async fn create_general_comment_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let created = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "alice", "looks good", None, None, None, None, None).await.unwrap();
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
            repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "alice", "typo here", Some("src/main.rs"), Some(42), None, None, None).await.unwrap();
        assert_eq!(created.file_path.as_deref(), Some("src/main.rs"));
        assert_eq!(created.line, Some(42));
    }

    #[tokio::test]
    async fn comments_list_oldest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let first = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "alice", "first", None, None, None, None, None).await.unwrap();
        let second = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::Commit(&sha), "bob", "second", None, None, None, None, None).await.unwrap();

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

        repo.create_comment(Uuid::new_v4(), repo_a, CommentTarget::Commit(&sha1), "alice", "on repo_a/sha1", None, None, None, None, None).await.unwrap();
        repo.create_comment(Uuid::new_v4(), repo_a, CommentTarget::Commit(&sha2), "alice", "on repo_a/sha2", None, None, None, None, None).await.unwrap();
        repo.create_comment(Uuid::new_v4(), repo_b, CommentTarget::Commit(&sha1), "alice", "on repo_b/sha1", None, None, None, None, None).await.unwrap();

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

        let created = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "please split this up", None, None, None, None, None).await.unwrap();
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

        let plain = repo.create_comment(Uuid::new_v4(), repo_id, CommentTarget::MergeRequest(mr_id), "alice", "nice", None, None, Some(CommentCategory::Comment), None, None).await.unwrap();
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
}
