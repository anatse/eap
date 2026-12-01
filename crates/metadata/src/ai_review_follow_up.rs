//! `managed-mr-ai-review` task 2.2 (REQ-CR-015, D4): one follow-up task per finding fingerprint
//! `(repo, MR, file, category, normalized title)`. The fingerprint deliberately excludes the head
//! SHA and generation, so the same problem found again points at the task already tracking it.
//!
//! The task id is derived from the fingerprint, not from the run: two concurrent publishes, a
//! retry after a restart, or the same finding on a later head all resolve to one task.

use async_trait::async_trait;
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewFollowUpKey {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub file: String,
    pub category: String,
    pub normalized_title: String,
}

#[async_trait]
pub trait AiReviewFollowUpRepository: Send + Sync {
    /// The deterministic id of the task this fingerprint tracks, derived by the database from the
    /// key alone.
    async fn deterministic_task_id(&self, key: &AiReviewFollowUpKey) -> Result<Uuid>;

    /// The task already linked to this fingerprint, if any.
    async fn task_for(&self, key: &AiReviewFollowUpKey) -> Result<Option<Uuid>>;

    /// Records the link, answering the task id that won (the existing one on a conflict).
    async fn link(&self, key: &AiReviewFollowUpKey, task_id: Uuid) -> Result<Uuid>;
}

pub struct PostgresAiReviewFollowUpRepository {
    pool: PgPool,
}

impl PostgresAiReviewFollowUpRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AiReviewFollowUpRepository for PostgresAiReviewFollowUpRepository {
    async fn deterministic_task_id(&self, key: &AiReviewFollowUpKey) -> Result<Uuid> {
        sqlx::query_scalar(
            "SELECT md5('enterprise-git-platform:ai-review-follow-up:v1:' || $1::text || ':' || $2::text || ':' || $3 || ':' || $4 || ':' || $5)::uuid",
        )
        .bind(key.repo_id.as_uuid())
        .bind(key.mr_id)
        .bind(&key.file)
        .bind(&key.category)
        .bind(&key.normalized_title)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to derive the AI review follow-up task id: {e}")))
    }

    async fn task_for(&self, key: &AiReviewFollowUpKey) -> Result<Option<Uuid>> {
        sqlx::query_scalar(
            "SELECT task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2 AND file = $3 AND category = $4 AND normalized_title = $5",
        )
        .bind(key.repo_id.as_uuid())
        .bind(key.mr_id)
        .bind(&key.file)
        .bind(&key.category)
        .bind(&key.normalized_title)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review follow-up: {e}")))
    }

    async fn link(&self, key: &AiReviewFollowUpKey, task_id: Uuid) -> Result<Uuid> {
        let inserted: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO ai_review_follow_up (repo_id, mr_id, file, category, normalized_title, task_id) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (repo_id, mr_id, file, category, normalized_title) DO NOTHING \
             RETURNING task_id",
        )
        .bind(key.repo_id.as_uuid())
        .bind(key.mr_id)
        .bind(&key.file)
        .bind(&key.category)
        .bind(&key.normalized_title)
        .bind(task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to link the AI review follow-up: {e}")))?;
        match inserted {
            Some(task_id) => Ok(task_id),
            None => self.task_for(key).await?.ok_or_else(|| Error::Other("a conflicting AI review follow-up cannot be read back".to_owned())),
        }
    }
}
