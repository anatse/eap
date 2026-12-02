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
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("run is not in this repository", None));
        }
        let task_id = run.agent_task_id.ok_or_else(|| McpError::invalid_request("this run is not a reviewer of an AI review", None))?;
        let reviewers = metadata::PostgresAiReviewReviewerRepository::new(self.db_pool.clone());
        let job = reviewers
            .job_for_task(task_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read this run's reviewer job: {error}"), None))?
            .ok_or_else(|| McpError::invalid_request("this run is not a reviewer of an AI review", None))?;
        if job.repo_id != repo_id {
            return Err(McpError::invalid_request("this run's reviewer job belongs to another repository", None));
        }
        let result = reviewers
            .record_result(&job, &body)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to record the reviewer result: {error}"), None))?;
        Ok(Json(PublishReviewerResultOutput {
            repo_id: result.job.repo_id.as_uuid(),
            mr_id: result.job.mr_id,
            head_sha: result.job.head_sha,
            generation: result.job.generation,
            kind: result.job.kind.as_str().to_owned(),
            position: result.job.position,
            body_bytes: result.body.len(),
        }))
    }
}

/// A reviewer result is a findings text, not a transcript; the cap keeps one row bounded.
pub const PUBLISH_REVIEWER_RESULT_MAX_BYTES: usize = 256 * 1024;
