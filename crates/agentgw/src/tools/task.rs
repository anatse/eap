//! The bodies of the tools about agent tasks and their dependencies, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn create_task_impl(&self, params: CreateTaskParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "create_task", path: None, resource_ref: "" }).await?;

        if params.title.is_empty() {
            return Err(McpError::invalid_request("title must not be empty", None));
        }
        let priority = AgentTaskPriority::parse(&params.priority).map_err(|_| {
            McpError::invalid_request(format!("priority must be one of low/normal/high/urgent, got {:?}", params.priority), None)
        })?;
        if let Some(mr_id) = params.merge_request_id {
            self.owned_mr(repo_id, mr_id).await?;
        }
        if let Some(rc_id) = params.repository_change_id {
            let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM repository_change WHERE id = $1 AND repo_id = $2")
                .bind(rc_id)
                .bind(repo_id.as_uuid())
                .fetch_optional(&self.db_pool)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to check the repository change: {e}"), None))?;
            match kind.as_deref() {
                Some("operations") => {}
                Some(_) => return Err(McpError::invalid_request("repository_change_id must be this repository's operations change -- adopted spec-change tasks come from adopt_spec_change", None)),
                None => return Err(McpError::invalid_request("repository_change_id is not a change in this repository", None)),
            }
        }
        Self::validate_skill_tags(&params.skill_tags)?;
        // REQ-ECI-001/005 / ECI-R1: an agent may not add an owner-approved
        // execution pin when creating a task through MCP either.
        if kind == auth::pat::TokenKind::Agent && metadata::carries_execution_pin(&params.skill_tags) {
            return Err(McpError::invalid_request(
                "an agent may not create a task with an execution pin; only a person, seed or adoption may set it",
                None,
            ));
        }

        let task = self
            .agent_tasks
            .create_with_start(Uuid::new_v4(), repo_id, &params.title, &params.description, priority, &claims.subject, params.merge_request_id, params.repository_change_id, &params.skill_tags, params.start_not_before)
            .await
            .map_err(Self::map_task_error)?;
        self.publish_task_status_changed(&task, "created").await;
        Ok(Json(task.into()))
    }

    pub(crate) async fn list_open_tasks_impl(&self, params: ListOpenTasksParams, parts: http::request::Parts) -> Result<Json<ListTasksOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_open_tasks", path: None, resource_ref: "" }).await?;

        let tasks = self.agent_tasks.list_for_repo(repo_id, Some(AgentTaskStatus::Open)).await.map_err(Self::map_task_error)?;
        Ok(Json(ListTasksOutput { tasks: self.with_dispatch_waits(tasks).await? }))
    }

    pub(crate) async fn list_tasks_impl(&self, params: ListTasksParams, parts: http::request::Parts) -> Result<Json<ListTasksOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_tasks", path: None, resource_ref: "" }).await?;

        let status = match params.status.as_deref().map(AgentTaskStatus::parse) {
            Some(Ok(value)) => Some(value),
            Some(Err(_)) => return Err(McpError::invalid_request("status must be one of open/in_progress/blocked/done/cancelled", None)),
            None => None,
        };

        let tasks = if let Some(mr_id) = params.merge_request_id {
            self.owned_mr(repo_id, mr_id).await?;
            let tasks = self.agent_tasks.list_for_merge_request(mr_id).await.map_err(Self::map_task_error)?;
            tasks
                .into_iter()
                .filter(|task| task.repo_id == repo_id && status.as_ref().is_none_or(|expected| &task.status == expected))
                .collect()
        } else {
            self.agent_tasks.list_for_repo(repo_id, status).await.map_err(Self::map_task_error)?
        };

        let waiting: Vec<Uuid> = tasks.iter().filter(|task| task.status == AgentTaskStatus::InProgress).map(|task| task.id).collect();
        let mut waits = metadata::model_limit_wait::for_tasks(&self.db_pool, &waiting).await.map_err(|e| McpError::internal_error(format!("failed to read model limit waits: {e}"), None))?;
        let open: Vec<Uuid> = tasks.iter().filter(|task| task.status == AgentTaskStatus::Open).map(|task| task.id).collect();
        let mut dispatch_waits = metadata::dispatch_wait::for_tasks(&self.db_pool, &open).await.map_err(|e| McpError::internal_error(format!("failed to read dispatch waits: {e}"), None))?;
        let tasks = tasks.into_iter().map(|task| {
            let id = task.id;
            let mut output = AgentTaskOutput::from(task);
            output.dispatch_wait = dispatch_waits.remove(&id).map(|wait| DispatchWaitOutput { kind: wait.kind.to_owned(), reason: wait.reason.to_owned(), until: wait.until });
            output.model_limit_wait = waits.remove(&id).map(|wait| ModelLimitWaitOutput {
                deployment: wait.deployment, deployment_id: wait.deployment_id, limit_source: wait.limit_source,
                resumes_at: wait.resumes_at, waited_seconds: wait.waited_seconds, limit_seconds: wait.limit_seconds,
            });
            output
        }).collect();
        Ok(Json(ListTasksOutput { tasks }))
    }

    /// The tasks as output, `open` ones with what they wait for (REQ-STS-005).
    pub(crate) async fn with_dispatch_waits(&self, tasks: Vec<AgentTask>) -> Result<Vec<AgentTaskOutput>, McpError> {
        let open: Vec<Uuid> = tasks.iter().filter(|task| task.status == AgentTaskStatus::Open).map(|task| task.id).collect();
        let mut waits = metadata::dispatch_wait::for_tasks(&self.db_pool, &open).await.map_err(|e| McpError::internal_error(format!("failed to read dispatch waits: {e}"), None))?;
        Ok(tasks.into_iter().map(|task| {
            let id = task.id;
            let mut output = AgentTaskOutput::from(task);
            output.dispatch_wait = waits.remove(&id).map(|wait| DispatchWaitOutput { kind: wait.kind.to_owned(), reason: wait.reason.to_owned(), until: wait.until });
            output
        }).collect())
    }

    pub(crate) async fn claim_task_impl(&self, params: TaskIdParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "claim_task", path: None, resource_ref: "" }).await?;
        let existing = self.owned_task(repo_id, params.task_id).await?;

        let task = self.agent_tasks.claim(params.task_id, &claims.subject).await.map_err(Self::map_task_error)?;
        self.publish_task_status_changed(&task, existing.status.as_str()).await;
        Ok(Json(task.into()))
    }

    pub(crate) async fn release_task_impl(&self, params: TaskIdParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "release_task", path: None, resource_ref: "" }).await?;
        let existing = self.owned_task(repo_id, params.task_id).await?;

        let task = self.agent_tasks.release(params.task_id, &claims.subject).await.map_err(Self::map_task_error)?;
        self.publish_task_status_changed(&task, existing.status.as_str()).await;
        Ok(Json(task.into()))
    }

    pub(crate) async fn complete_task_impl(&self, params: CompleteTaskParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "complete_task", path: None, resource_ref: "" }).await?;
        let existing = self.owned_task(repo_id, params.task_id).await?;
        // Before the task closes: a merge request that is not this repository's must not leave the task done without its link.
        if let Some(mr_id) = params.merge_request_id {
            self.owned_mr(repo_id, mr_id).await?;
        }

        let task_result = self.agent_tasks.complete_with_merge_request(params.task_id, &claims.subject, params.merge_request_id).await;
        if let Err(error) = self.spec.complete_product_process_phase_task(params.task_id).await {
            tracing::error!(%error, task_id = %params.task_id, "failed to advance completed product-process phase via MCP");
            return Err(McpError::internal_error(format!("failed to reconcile completed product-process phase: {error}"), None));
        }
        let task = task_result.map_err(Self::map_task_error)?;
        self.publish_task_status_changed(&task, existing.status.as_str()).await;
        self.announce_unblocked_dependents(task.id).await;
        Ok(Json(task.into()))
    }

    pub(crate) async fn cancel_task_impl(&self, params: TaskIdParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if kind != auth::pat::TokenKind::Human {
            return Err(McpError::invalid_request("only a person may cancel a task", None));
        }
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "cancel_task", path: None, resource_ref: "" }).await?;
        let existing = self.owned_task(repo_id, params.task_id).await?;
        let task = self.agent_tasks.cancel(params.task_id).await.map_err(Self::map_task_error)?;
        self.publish_task_status_changed(&task, existing.status.as_str()).await;
        Ok(Json(task.into()))
    }

    pub(crate) async fn add_task_dependency_impl(&self, params: TaskDependencyParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "add_task_dependency", path: None, resource_ref: "" }).await?;
        self.owned_task(repo_id, params.task_id).await?;
        self.authorize_cross_repo_task(&claims, params.blocking_task_id).await?;

        let task = self.agent_tasks.add_dependency(params.task_id, params.blocking_task_id, &claims.subject).await.map_err(Self::map_task_error)?;
        Ok(Json(task.into()))
    }

    pub(crate) async fn remove_task_dependency_impl(&self, params: TaskDependencyParams, parts: http::request::Parts) -> Result<Json<AgentTaskOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "remove_task_dependency", path: None, resource_ref: "" }).await?;
        let existing = self.owned_task(repo_id, params.task_id).await?;
        self.authorize_cross_repo_task(&claims, params.blocking_task_id).await?;

        let task = self.agent_tasks.remove_dependency(params.task_id, params.blocking_task_id).await.map_err(Self::map_task_error)?;
        if existing.status == metadata::AgentTaskStatus::Blocked && task.status == metadata::AgentTaskStatus::Open {
            self.publish_task_status_changed(&task, metadata::AgentTaskStatus::Blocked.as_str()).await;
        }
        Ok(Json(task.into()))
    }

    pub(crate) async fn list_task_blockers_impl(&self, params: TaskIdParams, parts: http::request::Parts) -> Result<Json<ListDependencyTasksOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_task_blockers", path: None, resource_ref: "" }).await?;
        self.owned_task(repo_id, params.task_id).await?;

        let blockers = self.agent_tasks.list_blockers(params.task_id).await.map_err(Self::map_task_error)?;
        Ok(Json(ListDependencyTasksOutput { tasks: self.filter_readable_tasks(&claims, repo_id, blockers).await }))
    }

    pub(crate) async fn list_task_blocked_impl(&self, params: TaskIdParams, parts: http::request::Parts) -> Result<Json<ListDependencyTasksOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_task_blocked", path: None, resource_ref: "" }).await?;
        self.owned_task(repo_id, params.task_id).await?;

        let blocked = self.agent_tasks.list_blocked_by(params.task_id).await.map_err(Self::map_task_error)?;
        Ok(Json(ListDependencyTasksOutput { tasks: self.filter_readable_tasks(&claims, repo_id, blocked).await }))
    }
}
