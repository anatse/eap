//! `managed-mr-ai-review` task 1.6 (REQ-CR-014, D6): the durable result channel of the read-only
//! reviewer role.
//!
//! A reviewer or synthesizer job binds one managed Agent Run's task to the exact work identity it
//! reviews, `(repo_id, mr_id, head_sha, generation)`. `publish_reviewer_result` resolves the job
//! from the run's own task, so a reviewer cannot report on another merge request or generation, and
//! no conversation session is involved. A retry overwrites the same result row; another generation
//! can never read it.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewReviewerKind {
    Reviewer,
    Synthesis,
}

impl AiReviewReviewerKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AiReviewReviewerKind::Reviewer => "reviewer",
            AiReviewReviewerKind::Synthesis => "synthesis",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "reviewer" => Ok(AiReviewReviewerKind::Reviewer),
            "synthesis" => Ok(AiReviewReviewerKind::Synthesis),
            other => Err(Error::Other(format!("unknown ai_review_reviewer_job.kind {other:?} in a stored row"))),
        }
    }
}

/// The work one managed Agent Run's task reviews. `position` is 0 for the synthesizer and 1..=5 for
/// a reviewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewReviewerJob {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: String,
    pub generation: i64,
    pub kind: AiReviewReviewerKind,
    pub position: i16,
    pub agent_task_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewReviewerResult {
    pub job: AiReviewReviewerJob,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait AiReviewReviewerRepository: Send + Sync {
    /// Binds the task to the work identity. Idempotent for the same identity.
    async fn create_job(&self, job: &AiReviewReviewerJob) -> Result<()>;

    /// The job of one managed run's task, if that task reviews a merge request.
    async fn job_for_task(&self, agent_task_id: Uuid) -> Result<Option<AiReviewReviewerJob>>;

    /// Stores the reviewer's or synthesizer's body for the job's identity; a retry replaces the
    /// same row instead of creating a second one.
    async fn record_result(&self, job: &AiReviewReviewerJob, body: &str) -> Result<AiReviewReviewerResult>;

    /// Every result of one review identity, reviewer results in position order and the synthesis
    /// last.
    async fn list_results(&self, repo_id: RepoId, mr_id: Uuid, head_sha: &str, generation: i64) -> Result<Vec<AiReviewReviewerResult>>;
}

pub struct PostgresAiReviewReviewerRepository {
    pool: PgPool,
}

impl PostgresAiReviewReviewerRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn job_of(row: (Uuid, Uuid, String, i64, String, i16, Uuid)) -> Result<AiReviewReviewerJob> {
    let (repo_id, mr_id, head_sha, generation, kind, position, agent_task_id) = row;
    Ok(AiReviewReviewerJob {
        repo_id: RepoId::new(repo_id),
        mr_id,
        head_sha,
        generation,
        kind: AiReviewReviewerKind::parse(&kind)?,
        position,
        agent_task_id,
    })
}

#[async_trait]
impl AiReviewReviewerRepository for PostgresAiReviewReviewerRepository {
    async fn create_job(&self, job: &AiReviewReviewerJob) -> Result<()> {
        sqlx::query(
            "INSERT INTO ai_review_reviewer_job (repo_id, mr_id, head_sha, generation, kind, position, agent_task_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (repo_id, mr_id, head_sha, generation, kind, position) DO NOTHING",
        )
        .bind(job.repo_id.as_uuid())
        .bind(job.mr_id)
        .bind(&job.head_sha)
        .bind(job.generation)
        .bind(job.kind.as_str())
        .bind(job.position)
        .bind(job.agent_task_id)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to create the AI review reviewer job: {e}")))?;
        Ok(())
    }

    async fn job_for_task(&self, agent_task_id: Uuid) -> Result<Option<AiReviewReviewerJob>> {
        let row: Option<(Uuid, Uuid, String, i64, String, i16, Uuid)> = sqlx::query_as(
            "SELECT repo_id, mr_id, head_sha, generation, kind, position, agent_task_id \
             FROM ai_review_reviewer_job WHERE agent_task_id = $1",
        )
        .bind(agent_task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review reviewer job: {e}")))?;
        row.map(job_of).transpose()
    }

    async fn record_result(&self, job: &AiReviewReviewerJob, body: &str) -> Result<AiReviewReviewerResult> {
        if body.trim().is_empty() {
            return Err(Error::InvalidInput("the reviewer result must not be empty".to_owned()));
        }
        let row: Option<(String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "INSERT INTO ai_review_reviewer_result (repo_id, mr_id, head_sha, generation, kind, position, body) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (repo_id, mr_id, head_sha, generation, kind, position) DO UPDATE SET body = EXCLUDED.body, updated_at = now() \
               WHERE ai_review_reviewer_result.deleted_at IS NULL \
             RETURNING body, created_at, updated_at",
        )
        .bind(job.repo_id.as_uuid())
        .bind(job.mr_id)
        .bind(&job.head_sha)
        .bind(job.generation)
        .bind(job.kind.as_str())
        .bind(job.position)
        .bind(body)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record the AI review reviewer result: {e}")))?;
        let row = row.ok_or_else(|| Error::Conflict("an expired AI review result cannot be restored".to_owned()))?;
        Ok(AiReviewReviewerResult { job: job.clone(), body: row.0, created_at: row.1, updated_at: row.2 })
    }

    async fn list_results(&self, repo_id: RepoId, mr_id: Uuid, head_sha: &str, generation: i64) -> Result<Vec<AiReviewReviewerResult>> {
        let rows: Vec<(Uuid, Uuid, String, i64, String, i16, Uuid, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT job.repo_id, job.mr_id, job.head_sha, job.generation, job.kind, job.position, job.agent_task_id, \
                    result.body, result.created_at, result.updated_at \
             FROM ai_review_reviewer_job job \
             JOIN ai_review_reviewer_result result USING (repo_id, mr_id, head_sha, generation, kind, position) \
             WHERE job.repo_id = $1 AND job.mr_id = $2 AND job.head_sha = $3 AND job.generation = $4 \
               AND result.deleted_at IS NULL \
             ORDER BY (result.kind = 'synthesis'), result.position",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(generation)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list the AI review reviewer results: {e}")))?;
        rows.into_iter()
            .map(|(repo_id, mr_id, head_sha, generation, kind, position, agent_task_id, body, created_at, updated_at)| {
                Ok(AiReviewReviewerResult {
                    job: job_of((repo_id, mr_id, head_sha, generation, kind, position, agent_task_id))?,
                    body,
                    created_at,
                    updated_at,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentTaskPriority, AgentTaskRepository, AiReviewRuleRepository, MergeRequestRepository, PostgresAgentTaskRepository, PostgresMergeRequestRepository};

    async fn fixture(pool: &PgPool, title: &str) -> (RepoId, Uuid, Uuid) {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        let mr_id = Uuid::new_v4();
        PostgresMergeRequestRepository::new(pool.clone())
            .create(mr_id, repo_id, "master", repo_id, &format!("feature-{mr_id}"), title, "", "alice", false, None)
            .await
            .unwrap();
        let task_id = Uuid::new_v4();
        PostgresAgentTaskRepository::new(pool.clone())
            .create(task_id, repo_id, "Review the merge request", "read-only review", AgentTaskPriority::Normal, "alice", None, None, &["reviewer".to_owned()])
            .await
            .unwrap();
        (repo_id, mr_id, task_id)
    }

    #[tokio::test]
    async fn a_result_is_bound_to_its_run_task_and_generation() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, mr_id, task_id) = fixture(&pool, "AI Review").await;
        let rules = crate::PostgresAiReviewRuleRepository::new(pool.clone());
        let generation = rules.observe_title(repo_id, mr_id, true).await.unwrap().generation;
        let reviewers = PostgresAiReviewReviewerRepository::new(pool.clone());

        let job = AiReviewReviewerJob { repo_id, mr_id, head_sha: "a".repeat(40), generation, kind: AiReviewReviewerKind::Reviewer, position: 1, agent_task_id: task_id };
        reviewers.create_job(&job).await.unwrap();
        assert_eq!(reviewers.job_for_task(task_id).await.unwrap(), Some(job.clone()));

        let first = reviewers.record_result(&job, "one finding").await.unwrap();
        let retry = reviewers.record_result(&job, "one finding, reworded").await.unwrap();
        assert_eq!(first.created_at, retry.created_at, "a retry overwrites the same row");
        assert_eq!(retry.body, "one finding, reworded");

        let results = reviewers.list_results(repo_id, mr_id, &job.head_sha, generation).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].job, job);
        assert_eq!(results[0].body, "one finding, reworded");

        let other_generation = reviewers.list_results(repo_id, mr_id, &job.head_sha, generation + 1).await.unwrap();
        assert!(other_generation.is_empty(), "another generation never reads this result");
    }

    #[tokio::test]
    async fn another_task_cannot_claim_a_ready_result() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, mr_id, task_id) = fixture(&pool, "AI Review").await;
        let rules = crate::PostgresAiReviewRuleRepository::new(pool.clone());
        let generation = rules.observe_title(repo_id, mr_id, true).await.unwrap().generation;
        let reviewers = PostgresAiReviewReviewerRepository::new(pool.clone());
        let job = AiReviewReviewerJob { repo_id, mr_id, head_sha: "b".repeat(40), generation, kind: AiReviewReviewerKind::Reviewer, position: 1, agent_task_id: task_id };
        reviewers.create_job(&job).await.unwrap();
        reviewers.record_result(&job, "finding").await.unwrap();

        let stranger = Uuid::new_v4();
        assert_eq!(reviewers.job_for_task(stranger).await.unwrap(), None, "only the run whose task was bound can report");
    }

    #[tokio::test]
    async fn the_synthesizer_result_sorts_last_and_uses_position_zero() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, mr_id, task_id) = fixture(&pool, "AI Review").await;
        let rules = crate::PostgresAiReviewRuleRepository::new(pool.clone());
        let generation = rules.observe_title(repo_id, mr_id, true).await.unwrap().generation;
        let reviewers = PostgresAiReviewReviewerRepository::new(pool.clone());
        let head = "c".repeat(40);
        let reviewer_job = AiReviewReviewerJob { repo_id, mr_id, head_sha: head.clone(), generation, kind: AiReviewReviewerKind::Reviewer, position: 2, agent_task_id: task_id };
        reviewers.create_job(&reviewer_job).await.unwrap();
        reviewers.record_result(&reviewer_job, "reviewer body").await.unwrap();

        let synth_task = {
            let mut title = "Synthesize".to_owned();
            title.push_str(&Uuid::new_v4().to_string());
            PostgresAgentTaskRepository::new(pool.clone())
                .create(Uuid::new_v4(), repo_id, &title, "merge findings", AgentTaskPriority::Normal, "alice", None, None, &["reviewer".to_owned()])
                .await
                .unwrap()
                .id
        };
        let synth_job = AiReviewReviewerJob { repo_id, mr_id, head_sha: head.clone(), generation, kind: AiReviewReviewerKind::Synthesis, position: 0, agent_task_id: synth_task };
        reviewers.create_job(&synth_job).await.unwrap();
        reviewers.record_result(&synth_job, "summary body").await.unwrap();

        let results = reviewers.list_results(repo_id, mr_id, &head, generation).await.unwrap();
        assert_eq!(results.iter().map(|r| r.job.kind).collect::<Vec<_>>(), vec![AiReviewReviewerKind::Reviewer, AiReviewReviewerKind::Synthesis]);
    }

    #[tokio::test]
    async fn an_empty_body_is_refused() {
        let pool = test_support::ephemeral_db_pool().await;
        let (repo_id, mr_id, task_id) = fixture(&pool, "AI Review").await;
        let rules = crate::PostgresAiReviewRuleRepository::new(pool.clone());
        let generation = rules.observe_title(repo_id, mr_id, true).await.unwrap().generation;
        let reviewers = PostgresAiReviewReviewerRepository::new(pool);
        let job = AiReviewReviewerJob { repo_id, mr_id, head_sha: "d".repeat(40), generation, kind: AiReviewReviewerKind::Reviewer, position: 1, agent_task_id: task_id };
        reviewers.create_job(&job).await.unwrap();
        assert!(matches!(reviewers.record_result(&job, "  ").await, Err(Error::InvalidInput(_))));
    }
}
