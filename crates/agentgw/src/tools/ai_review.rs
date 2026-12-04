//! The body of `publish_reviewer_result` (`managed-mr-ai-review` 1.6).
//!
//! The run names itself; the platform resolves the reviewer job from the run's own task. That is
//! what keeps the result on the exact `(repo, MR, head SHA, generation)` the run was started for,
//! and what makes a conversation session unnecessary.

use crate::*;
use metadata::{
    AiReviewEvalRepository as _, AiReviewProcessTaskRepository as _, AiReviewReviewerRepository as _,
};
use std::collections::BTreeSet;

impl AgentGateway {
    pub(crate) async fn create_ai_review_eval_run_impl(
        &self,
        params: CreateAiReviewEvalRunParams,
        parts: http::request::Parts,
    ) -> Result<Json<CreateAiReviewEvalRunOutput>, McpError> {
        let (claims, _kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "create_ai_review_eval_run", None)
            .await?;
        if params.dataset_version.trim().is_empty() || params.cases.is_empty() {
            return Err(McpError::invalid_request(
                "dataset_version and at least one eval case are required",
                None,
            ));
        }
        let mut case_ids = BTreeSet::new();
        let mut task_ids = BTreeSet::new();
        let mut profile_versions = BTreeSet::new();
        let mut cases = Vec::with_capacity(params.cases.len());
        let evals = metadata::PostgresAiReviewEvalRepository::new(self.db_pool.clone());
        for case in params.cases {
            if case.case_id.trim().is_empty()
                || !matches!(case.profile_role.as_str(), "reviewer" | "supervisor")
                || case.profile_version <= 0
                || !case_ids.insert((case.case_id.clone(), case.profile_id, case.profile_version))
                || !task_ids.insert(case.agent_task_id)
            {
                return Err(McpError::invalid_request(
                    "eval cases must have unique non-empty ids and positive profile versions",
                    None,
                ));
            }
            let task = self.agent_tasks.get(case.agent_task_id).await.map_err(Self::map_task_error)?;
            let existing_case = evals
                .case_for_task(case.agent_task_id)
                .await
                .map_err(|error| McpError::internal_error(format!("failed to read eval task binding: {error}"), None))?;
            let is_retry = existing_case.as_ref().is_some_and(|stored| stored.eval_run_id == params.eval_run_id);
            let pinned_profile = format!(
                "product-process-profile:{}@{}",
                case.profile_id, case.profile_version
            );
            if task.repo_id != repo_id
                || (task.status != metadata::AgentTaskStatus::Open
                    && !(is_retry
                        && matches!(task.status, metadata::AgentTaskStatus::InProgress | metadata::AgentTaskStatus::Done)))
                || existing_case.as_ref().is_some_and(|stored| stored.eval_run_id != params.eval_run_id)
                || !task.skill_tags.iter().any(|tag| tag == &case.profile_role)
                || !task.skill_tags.iter().any(|tag| tag == &pinned_profile)
            {
                return Err(McpError::invalid_request(
                    "each eval task must be open in this repository and pinned to its reviewer profile version",
                    None,
                ));
            }
            profile_versions.insert((case.profile_role.clone(), case.profile_id, case.profile_version));
            cases.push(metadata::NewAiReviewEvalCase {
                eval_run_id: Uuid::nil(),
                case_id: case.case_id,
                profile_role: case.profile_role,
                profile_id: case.profile_id,
                profile_version: case.profile_version,
                agent_task_id: case.agent_task_id,
            });
        }
        let eval_run_id = params.eval_run_id;
        for case in &mut cases {
            case.eval_run_id = eval_run_id;
        }
        let versions = profile_versions
            .into_iter()
            .map(|(role, id, version)| serde_json::json!({"role": role, "profile_id": id, "profile_version": version}))
            .collect::<Vec<_>>();
        let expected_cases = i32::try_from(cases.len())
            .map_err(|_| McpError::invalid_request("too many eval cases", None))?;
        let run = evals
            .create_run_with_cases(
                &metadata::NewAiReviewEvalRun {
                    id: eval_run_id,
                    repo_id,
                    dataset_version: params.dataset_version,
                    expected_cases,
                    profile_versions: serde_json::Value::Array(versions),
                },
                &cases,
            )
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to create AI review eval run: {error}"), None)
            })?;
        Ok(Json(CreateAiReviewEvalRunOutput {
            id: run.id,
            dataset_version: run.dataset_version,
            expected_cases: run.expected_cases,
            profile_versions: run.profile_versions,
            status: run.status,
        }))
    }

    pub(crate) async fn get_ai_review_eval_run_impl(
        &self,
        params: GetAiReviewEvalRunParams,
        parts: http::request::Parts,
    ) -> Result<Json<GetAiReviewEvalRunOutput>, McpError> {
        let (claims, _kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Read, "get_ai_review_eval_run", None)
            .await?;
        let evals = metadata::PostgresAiReviewEvalRepository::new(self.db_pool.clone());
        let run = evals.get_run(params.eval_run_id).await.map_err(|error| {
            McpError::internal_error(format!("failed to read AI review eval run: {error}"), None)
        })?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("eval run is not in this repository", None));
        }
        let cases = evals.list_cases(run.id).await.map_err(|error| {
            McpError::internal_error(format!("failed to list AI review eval cases: {error}"), None)
        })?;
        Ok(Json(GetAiReviewEvalRunOutput {
            id: run.id,
            dataset_version: run.dataset_version,
            expected_cases: run.expected_cases,
            profile_versions: run.profile_versions,
            status: run.status,
            report: run.report,
            cases: cases
                .into_iter()
                .map(|case| AiReviewEvalCaseOutput {
                    case_id: case.case_id,
                    profile_role: case.profile_role,
                    profile_id: case.profile_id,
                    profile_version: case.profile_version,
                    agent_task_id: case.agent_task_id,
                    agent_run_id: case.agent_run_id,
                    status: case.status,
                    result: case.result,
                    usage_receipts: case.usage_receipts,
                    cost_micros: case.cost_micros,
                    latency_ms: case.latency_ms,
                })
                .collect(),
        }))
    }

    pub(crate) async fn finish_ai_review_eval_run_impl(
        &self,
        params: FinishAiReviewEvalRunParams,
        parts: http::request::Parts,
    ) -> Result<Json<FinishAiReviewEvalRunOutput>, McpError> {
        let (claims, _kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "finish_ai_review_eval_run", None)
            .await?;
        if !params.report.is_object() || params.report.to_string().len() > 1_048_576 {
            return Err(McpError::invalid_request(
                "eval report must be a JSON object no larger than 1 MiB",
                None,
            ));
        }
        let evals = metadata::PostgresAiReviewEvalRepository::new(self.db_pool.clone());
        let run = evals.get_run(params.eval_run_id).await.map_err(|error| {
            McpError::internal_error(format!("failed to read AI review eval run: {error}"), None)
        })?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("eval run is not in this repository", None));
        }
        let cases = evals.list_cases(run.id).await.map_err(|error| {
            McpError::internal_error(format!("failed to list AI review eval cases: {error}"), None)
        })?;
        if cases.len() != usize::try_from(run.expected_cases).unwrap_or(usize::MAX)
            || cases.iter().any(|case| matches!(case.status.as_str(), "queued" | "running"))
        {
            return Err(McpError::invalid_request(
                "all eval cases must reach a terminal state before the run can finish",
                None,
            ));
        }
        let status = if cases.iter().all(|case| case.status == "completed") {
            "completed"
        } else {
            "incomplete"
        };
        let run = evals
            .finish_run(run.id, status, &params.report)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to finish AI review eval run: {error}"), None)
            })?;
        Ok(Json(FinishAiReviewEvalRunOutput {
            id: run.id,
            status: run.status,
            finished_at: run.finished_at.map(|value| value.to_rfc3339()).unwrap_or_default(),
        }))
    }

    pub(crate) async fn publish_ai_review_eval_result_impl(
        &self,
        params: PublishAiReviewEvalResultParams,
        parts: http::request::Parts,
    ) -> Result<Json<PublishAiReviewEvalResultOutput>, McpError> {
        let (claims, _kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(
            &claims,
            repo_id,
            Action::Write,
            "publish_ai_review_eval_result",
            None,
        )
        .await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.agent_run_id)?;
        let run = self
            .agent_runs
            .get(params.agent_run_id)
            .await
            .map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != claims.subject {
            return Err(McpError::invalid_request("run is not in this repository", None));
        }
        let result_size = params.result.to_string().len();
        if !params.result.is_object()
            || result_size == 0
            || result_size > PUBLISH_REVIEWER_RESULT_MAX_BYTES
        {
            return Err(McpError::invalid_request(
                "the eval result must be an object no larger than the platform accepts",
                None,
            ));
        }
        let case_status = match params.result.get("outcome").and_then(serde_json::Value::as_str) {
            Some("passed" | "findings") => "completed",
            Some("incomplete") => "incomplete",
            Some("unavailable") => "unavailable",
            _ => return Err(McpError::invalid_request(
                "eval result outcome must be passed, findings, incomplete or unavailable",
                None,
            )),
        };
        let task_id = run.agent_task_id.ok_or_else(|| {
            McpError::invalid_request("this run is not bound to an eval case", None)
        })?;
        let evals = metadata::PostgresAiReviewEvalRepository::new(self.db_pool.clone());
        let case = evals
            .case_for_task(task_id)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to resolve the eval case: {error}"), None)
            })?
            .ok_or_else(|| McpError::invalid_request("this run is not bound to an eval case", None))?;
        if case.agent_run_id.is_some_and(|bound| bound != run.id)
            || run.profile_id.as_deref().and_then(|id| Uuid::parse_str(id).ok()) != Some(case.profile_id)
            || run.profile_version != Some(case.profile_version)
        {
            return Err(McpError::invalid_request(
                "run identity does not match the pinned eval case",
                None,
            ));
        }
        let task = self
            .agent_tasks
            .get(task_id)
            .await
            .map_err(Self::map_task_error)?;
        if task.repo_id != repo_id
            || task.claimed_by.as_deref() != Some(claims.subject.as_str())
            || !matches!(task.status, metadata::AgentTaskStatus::InProgress | metadata::AgentTaskStatus::Done)
        {
            return Err(McpError::invalid_request("this eval task is not claimed by the run", None));
        }
        if task.status == metadata::AgentTaskStatus::Done {
            if case.status == case_status && case.result.as_ref() == Some(&params.result) {
                return Ok(Json(PublishAiReviewEvalResultOutput {
                    eval_run_id: case.eval_run_id,
                    case_id: case.case_id,
                    profile_id: case.profile_id,
                    profile_version: case.profile_version,
                }));
            }
            return Err(McpError::invalid_request(
                "a completed eval task cannot publish a different result",
                None,
            ));
        }
        evals
            .bind_agent_run(task_id, run.id)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to bind the eval case to its run: {error}"), None)
            })?;
        let usage_receipts = if let Some(ledger) = self.model_ledger.as_ref() {
            let events = ledger.usage_events_for_run(run.id).await.map_err(|error| {
                McpError::internal_error(format!("failed to read eval run usage receipts: {error}"), None)
            })?;
            Some(serde_json::Value::Array(events.into_iter().map(|event| serde_json::json!({
                "deployment_catalog_entity_id": event.deployment_catalog_entity_id,
                "request_key": event.request_key,
                "origin": event.origin,
                "input_tokens": event.input_tokens,
                "output_tokens": event.output_tokens,
                "provider_usage": event.provider_usage,
                "is_unknown": event.is_unknown,
                "request_state": event.request_state,
                "request_outcome": event.request_outcome,
                "server_recorded_at": event.server_recorded_at,
            })).collect()))
        } else {
            None
        };
        let latency_ms = run.started_at.map(|started| (chrono::Utc::now() - started).num_milliseconds().max(0));
        evals
            .record_case_result(task_id, case_status, Some(&params.result), usage_receipts.as_ref(), None, latency_ms)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to record the eval result: {error}"), None)
            })?;
        let completed = self
            .agent_tasks
            .complete_with_merge_request(task_id, &claims.subject, None)
            .await
            .map_err(Self::map_task_error)?;
        self.publish_task_status_changed(&completed, metadata::AgentTaskStatus::InProgress.as_str())
            .await;
        Ok(Json(PublishAiReviewEvalResultOutput {
            eval_run_id: case.eval_run_id,
            case_id: case.case_id,
            profile_id: case.profile_id,
            profile_version: case.profile_version,
        }))
    }
}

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
