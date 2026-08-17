//! `COMMIT_COMMENT` (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8) —
//! general or inline comments anchored to a commit SHA, independent of
//! any MR. `file_path`/`line` are both `None` for a general comment,
//! both `Some` for an inline (file + line) one — no separate "kind"
//! column, since the two are already distinguishable by whether the
//! location fields are present.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitComment {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub sha: Oid,
    pub author_subject: String,
    pub body: String,
    pub file_path: Option<String>,
    pub line: Option<i32>,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait CommitCommentRepository: Send + Sync {
    /// `file_path`/`line` must both be `Some` or both `None` — enforced
    /// by the caller (`apps/server::commit_comments`, this module's own
    /// doc), not this trait method, matching how `merge_request`'s own
    /// state-machine rules live at the API layer, not as a database
    /// constraint doing double duty as business logic.
    ///
    /// Each parameter is one `CommitComment` field with no natural
    /// grouping (a bag-of-fields struct would just move the same count
    /// one level out), so this is left as-is rather than bundled into
    /// an artificial params struct.
    #[allow(clippy::too_many_arguments)]
    async fn create_comment(
        &self,
        id: Uuid,
        repo_id: RepoId,
        sha: &Oid,
        author_subject: &str,
        body: &str,
        file_path: Option<&str>,
        line: Option<i32>,
    ) -> Result<CommitComment>;

    /// Oldest first — a comment thread's natural reading order.
    async fn list_comments(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CommitComment>>;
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
    String,
    String,
    String,
    Option<String>,
    Option<i32>,
    DateTime<Utc>,
);

fn row_to_comment(row: Row) -> Result<CommitComment> {
    Ok(CommitComment {
        id: row.0,
        repo_id: RepoId::new(row.1),
        sha: Oid::new(row.2)?,
        author_subject: row.3,
        body: row.4,
        file_path: row.5,
        line: row.6,
        created_at: row.7,
    })
}

#[async_trait]
impl CommitCommentRepository for PostgresCommitCommentRepository {
    async fn create_comment(
        &self,
        id: Uuid,
        repo_id: RepoId,
        sha: &Oid,
        author_subject: &str,
        body: &str,
        file_path: Option<&str>,
        line: Option<i32>,
    ) -> Result<CommitComment> {
        let row: Row = sqlx::query_as(
            "INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, file_path, line) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             RETURNING id, repo_id, sha, author_subject, body, file_path, line, created_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .bind(author_subject)
        .bind(body)
        .bind(file_path)
        .bind(line)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_comment(row)
    }

    async fn list_comments(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CommitComment>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, sha, author_subject, body, file_path, line, created_at \
             FROM commit_comment WHERE repo_id = $1 AND sha = $2 ORDER BY created_at",
        )
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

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

    fn a_sha() -> Oid {
        Oid::new("a".repeat(40)).unwrap()
    }

    #[tokio::test]
    async fn create_general_comment_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let created = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                &sha,
                "alice",
                "looks good",
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(created.body, "looks good");
        assert!(created.file_path.is_none());
        assert!(created.line.is_none());

        let listed = repo.list_comments(repo_id, &sha).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn an_inline_comment_carries_its_file_and_line() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let created = repo
            .create_comment(
                Uuid::new_v4(),
                repo_id,
                &sha,
                "alice",
                "typo here",
                Some("src/main.rs"),
                Some(42),
            )
            .await
            .unwrap();
        assert_eq!(created.file_path.as_deref(), Some("src/main.rs"));
        assert_eq!(created.line, Some(42));
    }

    #[tokio::test]
    async fn comments_list_oldest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitCommentRepository::new(pool);
        let sha = a_sha();

        let first = repo
            .create_comment(Uuid::new_v4(), repo_id, &sha, "alice", "first", None, None)
            .await
            .unwrap();
        let second = repo
            .create_comment(Uuid::new_v4(), repo_id, &sha, "bob", "second", None, None)
            .await
            .unwrap();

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

        repo.create_comment(
            Uuid::new_v4(),
            repo_a,
            &sha1,
            "alice",
            "on repo_a/sha1",
            None,
            None,
        )
        .await
        .unwrap();
        repo.create_comment(
            Uuid::new_v4(),
            repo_a,
            &sha2,
            "alice",
            "on repo_a/sha2",
            None,
            None,
        )
        .await
        .unwrap();
        repo.create_comment(
            Uuid::new_v4(),
            repo_b,
            &sha1,
            "alice",
            "on repo_b/sha1",
            None,
            None,
        )
        .await
        .unwrap();

        let listed = repo.list_comments(repo_a, &sha1).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].body, "on repo_a/sha1");
    }
}
