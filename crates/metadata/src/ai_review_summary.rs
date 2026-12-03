//! `managed-mr-ai-review` task 2.1 (REQ-CR-015, D4): the durable summary of one review identity.
//!
//! A summary row is what makes publishing idempotent (a retry finds it and posts nothing), what
//! links the merge request to the comment a person reads, and what records that an older
//! generation was superseded (`stale_at`, set exactly once, plus the reply that said so).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiReviewSummaryIdentity<'a> {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: &'a str,
    pub base_sha: &'a str,
    pub generation: i64,
    pub selected_tag: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewSummary {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: String,
    pub base_sha: String,
    pub generation: i64,
    pub selected_tag: String,
    /// The merge-request comment that carries this summary.
    pub comment_id: Uuid,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub stale_at: Option<DateTime<Utc>>,
    pub stale_reply_comment_id: Option<Uuid>,
}

#[async_trait]
pub trait AiReviewSummaryRepository: Send + Sync {
    async fn get(
        &self,
        identity: AiReviewSummaryIdentity<'_>,
    ) -> Result<Option<AiReviewSummary>>;

    /// Inserts the summary for its identity. A row already there (a retry, or a concurrent
    /// publish that won) is returned instead of a second row.
    async fn record(&self, summary: &AiReviewSummary) -> Result<AiReviewSummary>;

    /// Marks every other summary of this merge request stale and returns the identities that
    /// *just became* stale -- a retry sees none and posts no second reply.
    async fn mark_stale_except(
        &self,
        identity: AiReviewSummaryIdentity<'_>,
    ) -> Result<Vec<(String, String, i64, String, Uuid)>>;

    /// Remembers the reply that told a stale discussion about its replacement.
    async fn set_stale_reply(
        &self,
        identity: AiReviewSummaryIdentity<'_>,
        reply_comment_id: Uuid,
    ) -> Result<()>;
}

pub struct PostgresAiReviewSummaryRepository {
    pool: PgPool,
}

impl PostgresAiReviewSummaryRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type Row = (
    Uuid,
    Uuid,
    String,
    String,
    i64,
    String,
    Uuid,
    String,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<Uuid>,
);

fn summary_of(row: Row) -> AiReviewSummary {
    let (
        repo_id,
        mr_id,
        head_sha,
        base_sha,
        generation,
        selected_tag,
        comment_id,
        body,
        created_at,
        stale_at,
        stale_reply_comment_id,
    ) = row;
    AiReviewSummary {
        repo_id: RepoId::new(repo_id),
        mr_id,
        head_sha,
        base_sha,
        generation,
        selected_tag,
        comment_id,
        body,
        created_at,
        stale_at,
        stale_reply_comment_id,
    }
}

const COLUMNS: &str = "repo_id, mr_id, head_sha, base_sha, generation, selected_tag, comment_id, body, created_at, stale_at, stale_reply_comment_id";

#[async_trait]
impl AiReviewSummaryRepository for PostgresAiReviewSummaryRepository {
    async fn get(
        &self,
        identity: AiReviewSummaryIdentity<'_>,
    ) -> Result<Option<AiReviewSummary>> {
        let AiReviewSummaryIdentity {
            repo_id,
            mr_id,
            head_sha,
            base_sha,
            generation,
            selected_tag,
        } = identity;
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM ai_review_summary \
             WHERE repo_id = $1 AND mr_id = $2 AND head_sha = $3 AND base_sha = $4 \
               AND generation = $5 AND selected_tag = $6"
        )))
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(generation)
        .bind(selected_tag)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review summary: {e}")))?;
        Ok(row.map(summary_of))
    }

    async fn record(&self, summary: &AiReviewSummary) -> Result<AiReviewSummary> {
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO ai_review_summary \
             (repo_id, mr_id, head_sha, base_sha, generation, selected_tag, comment_id, body) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (repo_id, mr_id, head_sha, base_sha, generation, selected_tag) DO NOTHING \
             RETURNING {COLUMNS}"
        )))
        .bind(summary.repo_id.as_uuid())
        .bind(summary.mr_id)
        .bind(&summary.head_sha)
        .bind(&summary.base_sha)
        .bind(summary.generation)
        .bind(&summary.selected_tag)
        .bind(summary.comment_id)
        .bind(&summary.body)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record the AI review summary: {e}")))?;
        match row {
            Some(row) => Ok(summary_of(row)),
            None => self
                .get(AiReviewSummaryIdentity {
                    repo_id: summary.repo_id,
                    mr_id: summary.mr_id,
                    head_sha: &summary.head_sha,
                    base_sha: &summary.base_sha,
                    generation: summary.generation,
                    selected_tag: &summary.selected_tag,
                })
                .await?
                .ok_or_else(|| Error::Other("a conflicting AI review summary cannot be read back".to_owned())),
        }
    }

    async fn mark_stale_except(
        &self,
        identity: AiReviewSummaryIdentity<'_>,
    ) -> Result<Vec<(String, String, i64, String, Uuid)>> {
        let AiReviewSummaryIdentity {
            repo_id,
            mr_id,
            head_sha,
            base_sha,
            generation,
            selected_tag,
        } = identity;
        let comments: Vec<(String, String, i64, String, Uuid)> = sqlx::query_as(
            "UPDATE ai_review_summary SET stale_at = now() \
             WHERE repo_id = $1 AND mr_id = $2 AND stale_at IS NULL \
               AND NOT (head_sha = $3 AND base_sha = $4 AND generation = $5 AND selected_tag = $6) \
             RETURNING head_sha, base_sha, generation, selected_tag, comment_id",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(generation)
        .bind(selected_tag)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to mark older AI review summaries stale: {e}")))?;
        Ok(comments)
    }

    async fn set_stale_reply(
        &self,
        identity: AiReviewSummaryIdentity<'_>,
        reply_comment_id: Uuid,
    ) -> Result<()> {
        let AiReviewSummaryIdentity {
            repo_id,
            mr_id,
            head_sha,
            base_sha,
            generation,
            selected_tag,
        } = identity;
        sqlx::query(
            "UPDATE ai_review_summary SET stale_reply_comment_id = $7 \
             WHERE repo_id = $1 AND mr_id = $2 AND head_sha = $3 AND base_sha = $4 \
               AND generation = $5 AND selected_tag = $6",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(generation)
        .bind(selected_tag)
        .bind(reply_comment_id)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record the stale summary reply: {e}")))?;
        Ok(())
    }
}
