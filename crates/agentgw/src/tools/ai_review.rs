//! The body of `publish_reviewer_result` (`managed-mr-ai-review` 1.6).
//!
//! The run names itself; the platform resolves the reviewer job from the run's own task. That is
//! what keeps the result on the exact `(repo, MR, head SHA, generation)` the run was started for,
//! and what makes a conversation session unnecessary.

use crate::*;
use metadata::{AiReviewProcessTaskRepository as _, AiReviewReviewerRepository as _};

impl AgentGateway {
    pub(crate) async fn publish_reviewer_result_impl(&self, params: PublishReviewerResultParams, parts: http::request::Parts) -> Result<Json<PublishReviewerResultOutput>, McpError> {
        let (claims, _kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "publish_reviewer_result", None).await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.agent_run_id)?;
        let body = params.body.trim().to_owned();
        if body.is_empty() {
            return Err(McpError::invalid_request("the reviewer result must not be empty", None));
        }
        if body.len() > PUBLISH_REVIEWER_RESULT_MAX_BYTES {
            return Err(McpError::invalid_request("the reviewer result is larger than the platform accepts", None));
        }

        let run = self.agent_runs.get(params.agent_run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != claims.subject {
            return Err(McpError::invalid_request("run is not in this repository", None));
        }
        let task_id = run.agent_task_id.ok_or_else(|| McpError::invalid_request("this run is not a reviewer of an AI review", None))?;
        let reviewers = metadata::PostgresAiReviewReviewerRepository::new(self.db_pool.clone());
        if let Some(job) = reviewers
            .job_for_task(task_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read this run's reviewer job: {error}"), None))?
        {
            if job.repo_id != repo_id {
                return Err(McpError::invalid_request("this run's reviewer job belongs to another repository", None));
            }
            let result = reviewers
                .record_result(&job, &body)
                .await
                .map_err(|error| McpError::internal_error(format!("failed to record the reviewer result: {error}"), None))?;
            return Ok(Json(PublishReviewerResultOutput {
                repo_id: result.job.repo_id.as_uuid(),
                mr_id: result.job.mr_id,
                head_sha: result.job.head_sha,
                generation: result.job.generation,
                kind: result.job.kind.as_str().to_owned(),
                position: result.job.position,
                stage: None,
                body_bytes: result.body.len(),
            }));
        }

        let process_tasks = metadata::PostgresAiReviewProcessTaskRepository::new(self.db_pool.clone());
        let task = process_tasks
            .task_for_agent_task(task_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read this run's process task: {error}"), None))?
            .ok_or_else(|| McpError::invalid_request("this run is not a reviewer task of an AI review", None))?;
        let run_identity: Option<(Uuid, Uuid, String, i64)> = sqlx::query_as(
            "SELECT r.repo_id, r.mr_id, r.head_sha, r.generation
             FROM ai_review_run r
             JOIN context_pack p ON p.id = $2 AND p.run_id = $3 AND p.manifest = r.context_manifest
             WHERE r.id = $1 AND r.context_blocker IS NULL AND r.state IN ('queued', 'running')",
        )
        .bind(task.review_run_id)
        .bind(run.context_pack_id)
        .bind(run.id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to resolve this process task's review run: {error}"), None))?;
        let Some((job_repo, mr_id, head_sha, generation)) = run_identity else {
            return Err(McpError::invalid_request("this process task has no active review with a complete Context Pack", None));
        };
        if job_repo != repo_id.as_uuid() {
            return Err(McpError::invalid_request("this process task belongs to another repository", None));
        }
        let agent_task = self.agent_tasks.get(task_id).await.map_err(Self::map_task_error)?;
        if agent_task.repo_id != repo_id
            || agent_task.claimed_by.as_deref() != Some(claims.subject.as_str())
            || !matches!(agent_task.status, metadata::AgentTaskStatus::InProgress | metadata::AgentTaskStatus::Done)
        {
            return Err(McpError::invalid_request("this process task is not claimed by the reviewer run", None));
        }
        if agent_task.status == metadata::AgentTaskStatus::Done && task.result_body.as_deref() != Some(body.as_str()) {
            return Err(McpError::invalid_request("a completed process task cannot publish a different result", None));
        }
        let result = process_tasks
            .record_result(task_id, &body)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to record the process task result: {error}"), None))?;
        if agent_task.status == metadata::AgentTaskStatus::InProgress {
            let completed = self.agent_tasks.complete_with_merge_request(task_id, &claims.subject, None)
                .await.map_err(Self::map_task_error)?;
            self.publish_task_status_changed(&completed, metadata::AgentTaskStatus::InProgress.as_str()).await;
            self.announce_unblocked_dependents(task_id).await;
        }
        Ok(Json(PublishReviewerResultOutput {
            repo_id: job_repo,
            mr_id,
            head_sha,
            generation,
            kind: match result.kind {
                metadata::AiReviewProcessTaskKind::Reviewer => "reviewer",
                metadata::AiReviewProcessTaskKind::Supervisor => "synthesis",
            }.to_owned(),
            position: result.position,
            stage: Some(result.stage),
            body_bytes: body.len(),
        }))
    }
}

/// A reviewer result is a findings text, not a transcript; the cap keeps one row bounded.
pub const PUBLISH_REVIEWER_RESULT_MAX_BYTES: usize = 256 * 1024;
