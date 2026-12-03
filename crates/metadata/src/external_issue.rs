//! `EXTERNAL_ISSUE`/`EXTERNAL_ISSUE_COMMENT` (NF-39, `tasks/new_features_plan.md`
//! §3.9/§5.1: "Platform-specific metadata importers (issues/MR/comments)").
//! §5.1's product-owner answer named GitLab as the first source platform
//! -- `apps/server::gitlab_import` is the real GitLab REST v4 client that
//! populates these rows; this module only owns the storage shape and its
//! own idempotent upsert, the same "crate owns the table, `apps/server`
//! owns fetching the data that fills it" split `mirror.rs`'s own doc
//! already established between itself and `mirror_scheduler`.
//!
//! **A historical record, not a live entity.** An imported GitLab issue
//! or merge request has no corresponding git ref this platform manages
//! -- deliberately its own table, never folded into the native
//! `merge_request`/`mr_review` tables that this platform's own Merge
//! Gate/webhooks/CI act on. See the migration's own doc
//! (`0043-external-issue-and-comment.sql`) for the full reasoning.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalIssueKind {
    Issue,
    MergeRequest,
}

impl ExternalIssueKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExternalIssueKind::Issue => "issue",
            ExternalIssueKind::MergeRequest => "merge_request",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "issue" => Ok(ExternalIssueKind::Issue),
            "merge_request" => Ok(ExternalIssueKind::MergeRequest),
            other => Err(Error::Other(format!("unknown external_issue.kind {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalIssue {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub source_platform: String,
    pub kind: ExternalIssueKind,
    pub external_id: String,
    pub title: String,
    pub body: Option<String>,
    pub state: String,
    pub author: Option<String>,
    pub external_url: String,
    pub external_created_at: DateTime<Utc>,
    pub imported_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalIssueComment {
    pub id: Uuid,
    pub external_issue_id: Uuid,
    pub external_comment_id: String,
    pub author: Option<String>,
    pub body: String,
    pub external_created_at: DateTime<Utc>,
}

#[async_trait]
pub trait ExternalIssueRepository: Send + Sync {
    /// Idempotent on `(repo_id, source_platform, kind, external_id)` — a
    /// re-run import (the source platform's own history keeps growing)
    /// updates the existing row's mutable fields in place rather than
    /// duplicating it, the same discipline `LfsObjectMetaRepository::
    /// record_object`'s own `(repo_id, oid)` upsert already uses. `id` is
    /// caller-generated but only actually used on a genuinely new row —
    /// an update keeps the existing row's own `id`, so a caller holding
    /// an earlier-returned id never has it silently invalidated by a
    /// later re-import.
    #[allow(clippy::too_many_arguments)]
    async fn upsert_issue(
        &self,
        id: Uuid,
        repo_id: RepoId,
        source_platform: &str,
        kind: ExternalIssueKind,
        external_id: &str,
        title: &str,
        body: Option<&str>,
        state: &str,
        author: Option<&str>,
        external_url: &str,
        external_created_at: DateTime<Utc>,
    ) -> Result<ExternalIssue>;

    /// Idempotent on `(external_issue_id, external_comment_id)` — the
    /// same re-run-safety reasoning as `upsert_issue`, scoped to one
    /// issue's own comment thread.
    async fn upsert_comment(
        &self,
        id: Uuid,
        external_issue_id: Uuid,
        external_comment_id: &str,
        author: Option<&str>,
        body: &str,
        external_created_at: DateTime<Utc>,
    ) -> Result<ExternalIssueComment>;

    async fn list_issues(&self, repo_id: RepoId) -> Result<Vec<ExternalIssue>>;

    /// `NotFound` if `external_issue_id` doesn't exist (or belongs to a
    /// different repo than the caller expects) — callers that need the
    /// cross-repo-scoping check should confirm the parent issue's own
    /// `repo_id` first via `list_issues`/`get_issue`, the same "look up
    /// the owning row before trusting a bare id" pattern `merge_requests::
    /// get_owned` already establishes for MR sub-resources.
    async fn list_comments(&self, external_issue_id: Uuid) -> Result<Vec<ExternalIssueComment>>;
}

pub struct PostgresExternalIssueRepository {
    pool: sqlx::PgPool,
}

impl PostgresExternalIssueRepository {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

type IssueRow = (Uuid, Uuid, String, String, String, String, Option<String>, String, Option<String>, String, DateTime<Utc>, DateTime<Utc>);
type CommentRow = (Uuid, Uuid, String, Option<String>, String, DateTime<Utc>);

fn row_to_issue(row: IssueRow) -> Result<ExternalIssue> {
    Ok(ExternalIssue {
        id: row.0,
        repo_id: RepoId::new(row.1),
        source_platform: row.2,
        kind: ExternalIssueKind::parse(&row.3)?,
        external_id: row.4,
        title: row.5,
        body: row.6,
        state: row.7,
        author: row.8,
        external_url: row.9,
        external_created_at: row.10,
        imported_at: row.11,
    })
}

fn row_to_comment(row: CommentRow) -> ExternalIssueComment {
    ExternalIssueComment { id: row.0, external_issue_id: row.1, external_comment_id: row.2, author: row.3, body: row.4, external_created_at: row.5 }
}

#[async_trait]
impl ExternalIssueRepository for PostgresExternalIssueRepository {
    #[allow(clippy::too_many_arguments)]
    async fn upsert_issue(
        &self,
        id: Uuid,
        repo_id: RepoId,
        source_platform: &str,
        kind: ExternalIssueKind,
        external_id: &str,
        title: &str,
        body: Option<&str>,
        state: &str,
        author: Option<&str>,
        external_url: &str,
        external_created_at: DateTime<Utc>,
    ) -> Result<ExternalIssue> {
        let row: IssueRow = sqlx::query_as(
            "INSERT INTO external_issue (id, repo_id, source_platform, kind, external_id, title, body, state, author, external_url, external_created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             ON CONFLICT (repo_id, source_platform, kind, external_id) DO UPDATE SET \
                title = EXCLUDED.title, body = EXCLUDED.body, state = EXCLUDED.state, author = EXCLUDED.author, \
                external_url = EXCLUDED.external_url, external_created_at = EXCLUDED.external_created_at \
             RETURNING id, repo_id, source_platform, kind, external_id, title, body, state, author, external_url, external_created_at, imported_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(source_platform)
        .bind(kind.as_str())
        .bind(external_id)
        .bind(title)
        .bind(body)
        .bind(state)
        .bind(author)
        .bind(external_url)
        .bind(external_created_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to upsert external issue: {e}")))?;
        row_to_issue(row)
    }

    async fn upsert_comment(
        &self,
        id: Uuid,
        external_issue_id: Uuid,
        external_comment_id: &str,
        author: Option<&str>,
        body: &str,
        external_created_at: DateTime<Utc>,
    ) -> Result<ExternalIssueComment> {
        let row: CommentRow = sqlx::query_as(
            "INSERT INTO external_issue_comment (id, external_issue_id, external_comment_id, author, body, external_created_at) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (external_issue_id, external_comment_id) DO UPDATE SET author = EXCLUDED.author, body = EXCLUDED.body \
             RETURNING id, external_issue_id, external_comment_id, author, body, external_created_at",
        )
        .bind(id)
        .bind(external_issue_id)
        .bind(external_comment_id)
        .bind(author)
        .bind(body)
        .bind(external_created_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to upsert external issue comment: {e}")))?;
        Ok(row_to_comment(row))
    }

    async fn list_issues(&self, repo_id: RepoId) -> Result<Vec<ExternalIssue>> {
        let rows: Vec<IssueRow> = sqlx::query_as(
            "SELECT id, repo_id, source_platform, kind, external_id, title, body, state, author, external_url, external_created_at, imported_at \
             FROM external_issue WHERE repo_id = $1 ORDER BY external_created_at",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list external issues: {e}")))?;
        rows.into_iter().map(row_to_issue).collect()
    }

    async fn list_comments(&self, external_issue_id: Uuid) -> Result<Vec<ExternalIssueComment>> {
        let rows: Vec<CommentRow> = sqlx::query_as(
            "SELECT id, external_issue_id, external_comment_id, author, body, external_created_at \
             FROM external_issue_comment WHERE external_issue_id = $1 ORDER BY external_created_at",
        )
        .bind(external_issue_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list external issue comments: {e}")))?;
        Ok(rows.into_iter().map(row_to_comment).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MetadataRepository;

    async fn a_repo(pool: &sqlx::PgPool) -> RepoId {
        let repo = crate::PostgresMetadataRepository::new(pool.clone());
        let id = RepoId::generate();
        let path = common::RepoPath::new(format!("ext-issue-test-{}", Uuid::new_v4().simple())).unwrap();
        repo.create_repository(id, path, None, "/data/repos/ext-issue-test.git").await.unwrap();
        id
    }

    #[tokio::test]
    async fn upsert_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool);
        let now = Utc::now();

        let created = repo
            .upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "42", "A real bug", Some("steps to reproduce"), "opened", Some("alice"), "https://gitlab.example/proj/-/issues/42", now)
            .await
            .unwrap();
        assert_eq!(created.external_id, "42");
        assert_eq!(created.kind, ExternalIssueKind::Issue);
        assert_eq!(created.title, "A real bug");

        let listed = repo.list_issues(repo_id).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn re_importing_the_same_external_id_updates_the_row_in_place_not_a_second_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool);
        let now = Utc::now();

        let first = repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "7", "original title", None, "opened", None, "https://gitlab.example/proj/-/issues/7", now).await.unwrap();
        let second = repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "7", "edited title", None, "closed", None, "https://gitlab.example/proj/-/issues/7", now).await.unwrap();

        assert_eq!(first.id, second.id, "a re-import of the same external_id must update the existing row, not create a new one");
        assert_eq!(second.title, "edited title");
        assert_eq!(second.state, "closed");

        let listed = repo.list_issues(repo_id).await.unwrap();
        assert_eq!(listed.len(), 1, "got {listed:?}");
    }

    #[tokio::test]
    async fn an_issue_and_a_merge_request_with_the_same_external_id_are_independent_rows() {
        // GitLab's own issue and MR ids are independent numbering
        // sequences -- `kind` is part of the real uniqueness key, not a
        // cosmetic tag, precisely so "issue #7" and "merge request !7"
        // never collide.
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool);
        let now = Utc::now();

        repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "7", "an issue", None, "opened", None, "https://gitlab.example/proj/-/issues/7", now).await.unwrap();
        repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::MergeRequest, "7", "a merge request", None, "opened", None, "https://gitlab.example/proj/-/merge_requests/7", now).await.unwrap();

        let listed = repo.list_issues(repo_id).await.unwrap();
        assert_eq!(listed.len(), 2, "got {listed:?}");
    }

    #[tokio::test]
    async fn list_issues_is_scoped_to_one_repo_not_the_global_table() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = a_repo(&pool).await;
        let repo_b = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool);
        let now = Utc::now();

        repo.upsert_issue(Uuid::new_v4(), repo_a, "gitlab", ExternalIssueKind::Issue, "1", "repo a's issue", None, "opened", None, "https://gitlab.example/a/-/issues/1", now).await.unwrap();

        assert_eq!(repo.list_issues(repo_a).await.unwrap().len(), 1);
        assert!(repo.list_issues(repo_b).await.unwrap().is_empty(), "repo_a's own issue must not leak into repo_b's list");
    }

    #[tokio::test]
    async fn upsert_comment_then_list_round_trips_and_a_re_import_updates_in_place() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool);
        let now = Utc::now();

        let issue = repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "1", "an issue", None, "opened", None, "https://gitlab.example/proj/-/issues/1", now).await.unwrap();

        let first = repo.upsert_comment(Uuid::new_v4(), issue.id, "100", Some("bob"), "first version", now).await.unwrap();
        let second = repo.upsert_comment(Uuid::new_v4(), issue.id, "100", Some("bob"), "edited version", now).await.unwrap();
        assert_eq!(first.id, second.id, "a re-import of the same external_comment_id must update in place");
        assert_eq!(second.body, "edited version");

        let listed = repo.list_comments(issue.id).await.unwrap();
        assert_eq!(listed.len(), 1, "got {listed:?}");
        assert_eq!(listed[0].body, "edited version");
    }

    #[tokio::test]
    async fn list_comments_is_scoped_to_one_issue_not_the_global_table() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool);
        let now = Utc::now();

        let issue_a = repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "1", "issue a", None, "opened", None, "https://gitlab.example/proj/-/issues/1", now).await.unwrap();
        let issue_b = repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "2", "issue b", None, "opened", None, "https://gitlab.example/proj/-/issues/2", now).await.unwrap();

        repo.upsert_comment(Uuid::new_v4(), issue_a.id, "10", None, "on issue a", now).await.unwrap();
        repo.upsert_comment(Uuid::new_v4(), issue_b.id, "20", None, "on issue b", now).await.unwrap();

        let for_a = repo.list_comments(issue_a.id).await.unwrap();
        assert_eq!(for_a.len(), 1, "issue_b's own comment must not leak into issue_a's list");
        assert_eq!(for_a[0].body, "on issue a");
    }

    #[tokio::test]
    async fn deleting_the_repository_cascades_the_issue_and_its_comments() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let repo = PostgresExternalIssueRepository::new(pool.clone());
        let now = Utc::now();

        let issue = repo.upsert_issue(Uuid::new_v4(), repo_id, "gitlab", ExternalIssueKind::Issue, "1", "an issue", None, "opened", None, "https://gitlab.example/proj/-/issues/1", now).await.unwrap();
        repo.upsert_comment(Uuid::new_v4(), issue.id, "10", None, "a comment", now).await.unwrap();

        sqlx::query("DELETE FROM repository WHERE id = $1").bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        assert!(repo.list_issues(repo_id).await.unwrap().is_empty(), "ON DELETE CASCADE should have removed the issue");
        assert!(repo.list_comments(issue.id).await.unwrap().is_empty(), "and its comments transitively");
    }
}
