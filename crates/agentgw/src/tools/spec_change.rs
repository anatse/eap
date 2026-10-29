//! The bodies of the tools about spec changes, product processes, change sets and requirement ids, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn allocate_requirement_ids_impl(&self, params: AllocateRequirementIdsParams, parts: http::request::Parts) -> Result<Json<AllocateRequirementIdsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let system_id = match (params.system_id, params.repo_id) {
            (Some(system_id), _) => OrgId::new(system_id),
            (None, Some(repo_id)) => {
                let memberships = self
                    .system_repositories
                    .list_for_repo(RepoId::new(repo_id))
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to resolve the repository's System: {e}"), None))?;
                memberships.into_iter().next().map(|membership| membership.system_id).ok_or_else(|| McpError::invalid_request("this repository belongs to no System: call ensure_system_for_repository first", None))?
            }
            (None, None) => return Err(McpError::invalid_request("give system_id, or repo_id to have its System looked up", None)),
        };

        let org = self
            .organizations
            .get_organization(system_id)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to resolve system_id {system_id}: {e}"), None))?;
        if org.kind != OrgKind::System {
            return Err(McpError::invalid_request(
                format!("org {system_id} is not a System (kind = {}) -- requirement ids only allocate for a SYSTEM node", org.kind.as_str()),
                None,
            ));
        }

        spec::validate_allocation_prefix(&params.prefix).map_err(|message| McpError::invalid_request(message, None))?;
        let count = spec::validate_allocation_count(params.count).map_err(|message| McpError::invalid_request(message, None))?;

        let members = self
            .system_repositories
            .list_for_system(system_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list this System's repositories: {e}"), None))?;
        let Some(spec_repo) = members.iter().find(|m| m.role == SystemRepositoryRole::Spec) else {
            return Err(McpError::invalid_request(
                format!("System {system_id} has no spec repository (system_repository role=SPEC) to allocate requirement ids into -- call ensure_system_for_repository first"),
                None,
            ));
        };
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id: spec_repo.repo_id, action: Action::Write, tool: "allocate_requirement_ids", path: None, resource_ref: &params.prefix }).await?;

        let ids = self
            .spec
            .allocate_requirement_ids(system_id.as_uuid(), &params.prefix, count)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to allocate requirement ids: {e}"), None))?;

        Ok(Json(AllocateRequirementIdsOutput { ids }))
    }

    pub(crate) async fn open_change_set_impl(&self, params: OpenChangeSetParams, parts: http::request::Parts) -> Result<Json<OpenChangeSetOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if params.title.is_empty() {
            return Err(McpError::invalid_request("title must not be empty", None));
        }

        type WorkspaceIdentity = (Uuid, String);
        let (system_id, slug): WorkspaceIdentity =
            sqlx::query_as("SELECT w.system_id, c.slug FROM agent_workspace w JOIN spec_change c ON c.id = w.spec_change_id WHERE w.id = $1")
                .bind(params.workspace_id)
                .fetch_optional(&self.db_pool)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to resolve workspace: {e}"), None))?
                .ok_or_else(|| McpError::invalid_request(format!("no workspace {} exists", params.workspace_id), None))?;
        self.authorize_system_tool(&claims, system_id, Action::Write, "open_change_set").await?;

        self.validate_agent_run_for_system(system_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "open_change_set", &[], false, false, false).await?;
        }

        // A base set must belong to the same System: stacking across Systems
        // is meaningless coordination and would let a caller with standing on
        // one System name merge requests in another.
        let base_merge_requests: HashMap<Uuid, Uuid> = match params.stacked_on_workspace_id {
            Some(base_id) => {
                let base_system: Option<Uuid> = sqlx::query_scalar("SELECT system_id FROM agent_workspace WHERE id = $1")
                    .bind(base_id)
                    .fetch_optional(&self.db_pool)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to resolve the base workspace: {e}"), None))?;
                match base_system {
                    None => return Err(McpError::invalid_request(format!("no workspace {base_id} exists to stack on"), None)),
                    Some(other) if other != system_id => {
                        return Err(McpError::invalid_request(format!("workspace {base_id} belongs to a different System and cannot be a base for this set"), None))
                    }
                    Some(_) => {}
                }
                sqlx::query_as::<_, (Uuid, Uuid)>("SELECT repo_id, merge_request_id FROM agent_workspace_repository WHERE workspace_id = $1 AND merge_request_id IS NOT NULL")
                    .bind(base_id)
                    .fetch_all(&self.db_pool)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to read the base set's merge requests: {e}"), None))?
                    .into_iter()
                    .collect()
            }
            None => HashMap::new(),
        };

        type MemberRow = (Uuid, Uuid, String, String, Option<Uuid>);
        let members: Vec<MemberRow> = sqlx::query_as(
            "SELECT repo_id, repository_change_id, branch_name, status, merge_request_id \
             FROM agent_workspace_repository WHERE workspace_id = $1 ORDER BY repo_id",
        )
        .bind(params.workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| McpError::internal_error(format!("failed to read workspace repositories: {e}"), None))?;
        if members.is_empty() {
            return Err(McpError::invalid_request("this workspace has no repositories to open merge requests in", None));
        }

        for (repo_id_raw, _repository_change_id, branch_name, branch_status, existing_mr) in &members {
            // Idempotent: this workspace already recorded a merge request for
            // this repository, so return it rather than opening a second.
            if existing_mr.is_some() {
                continue;
            }
            let repo_id = RepoId::new(*repo_id_raw);
            if branch_status != "CREATED" {
                self.record_change_set_failure(params.workspace_id, repo_id, &format!("no merge request opened: this repository's workspace branch was never created (branch status {branch_status})")).await?;
                continue;
            }
            let stacked_on_mr_id = match params.stacked_on_workspace_id {
                Some(base_id) => match base_merge_requests.get(repo_id_raw) {
                    Some(mr_id) => Some(*mr_id),
                    None => {
                        self.record_change_set_failure(params.workspace_id, repo_id, &format!("no merge request opened: base workspace {base_id} has no merge request in this repository to stack on")).await?;
                        continue;
                    }
                },
                None => None,
            };
            if let Err(error) = self.authorize_tool(&claims, repo_id, Action::Write, "open_change_set", None).await {
                self.record_change_set_failure(params.workspace_id, repo_id, &error.to_string()).await?;
                continue;
            }
            let meta = ProvenanceMeta {
                model_id: params.model_id.clone(),
                session_id: Self::session_id_header(&parts),
                prompt_hash: params.prompt_hash.clone(),
                agent_run_id: params.agent_run_id,
                ..Default::default()
            };
            let spec = OpenMergeRequestSpec {
                repo_id,
                source_branch: branch_name,
                target_branch: None,
                stacked_on_mr_id,
                title: &params.title,
                description: &params.description,
                is_draft: params.is_draft,
            };
            match self.open_one_merge_request(&claims, kind, "open_change_set", spec, meta).await {
                Ok(mr) => {
                    sqlx::query("UPDATE agent_workspace_repository SET merge_request_id = $3, mr_status = 'OPENED', mr_error = NULL, updated_at = now() WHERE workspace_id = $1 AND repo_id = $2")
                        .bind(params.workspace_id)
                        .bind(repo_id.as_uuid())
                        .bind(mr.id)
                        .execute(&self.db_pool)
                        .await
                        .map_err(|e| McpError::internal_error(format!("merge request {} was opened but could not be recorded: {e}", mr.id), None))?;
                }
                Err(error) => self.record_change_set_failure(params.workspace_id, repo_id, &error.to_string()).await?,
            }
        }

        self.read_change_set_output(params.workspace_id, system_id, slug).await.map(Json)
    }

    pub(crate) async fn record_change_set_failure(&self, workspace_id: Uuid, repo_id: RepoId, error: &str) -> Result<(), McpError> {
        sqlx::query("UPDATE agent_workspace_repository SET mr_status = 'FAILED', mr_error = $3, updated_at = now() WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(repo_id.as_uuid())
            .bind(error)
            .execute(&self.db_pool)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to record a change-set failure: {e}"), None))?;
        Ok(())
    }

    /// The set's own status is **computed here, never stored** (`design.md`
    /// Р4): `agent_workspace.status` means branch creation, a different
    /// lifecycle entirely (Р3), and a second stored status would be one more
    /// thing able to disagree with the merge requests themselves.
    pub(crate) async fn read_change_set_output(&self, workspace_id: Uuid, system_id: Uuid, slug: String) -> Result<OpenChangeSetOutput, McpError> {
        type MemberRow = (Uuid, Uuid, String, Option<Uuid>, Option<String>, Option<String>);
        let rows: Vec<MemberRow> = sqlx::query_as(
            "SELECT repo_id, repository_change_id, branch_name, merge_request_id, mr_status, mr_error \
             FROM agent_workspace_repository WHERE workspace_id = $1 ORDER BY repo_id",
        )
        .bind(workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| McpError::internal_error(format!("failed to read the change set: {e}"), None))?;

        let statuses: Vec<&str> = rows.iter().map(|row| row.4.as_deref().unwrap_or("PENDING")).collect();
        let status = if statuses.iter().all(|value| *value == "OPENED") {
            "READY"
        } else if statuses.iter().all(|value| *value == "FAILED") {
            "FAILED"
        } else {
            "PARTIAL"
        };
        Ok(OpenChangeSetOutput {
            workspace_id,
            system_id,
            slug,
            status: status.to_string(),
            repositories: rows
                .into_iter()
                .map(|(repo_id, repository_change_id, branch_name, merge_request_id, mr_status, mr_error)| ChangeSetRepositoryOutput {
                    repo_id,
                    repository_change_id,
                    branch_name,
                    merge_request_id,
                    mr_status,
                    mr_error,
                })
                .collect(),
        })
    }

    pub(crate) async fn list_spec_changes_impl(&self, params: ListSpecChangesParams, parts: http::request::Parts) -> Result<Json<ListSpecChangesOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "list_spec_changes").await?;
        let changes = self
            .spec
            .get_changes(params.system_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list spec changes: {e}"), None))?;
        Ok(Json(ListSpecChangesOutput {
            changes: changes
                .into_iter()
                .map(|change| SpecChangeSummaryOutput {
                    slug: change.slug,
                    title: change.title,
                    created_from_sha: change.created_from_sha,
                    archived_at: change.archived_at,
                    delta_count: change.delta_count,
                    task_count: change.task_count,
                })
                .collect(),
        }))
    }

    pub(crate) async fn list_product_process_executions_impl(&self, params: ListProductProcessExecutionsParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "list_product_process_executions")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request("repository change is not readable", None))?;
        let executions = self
            .spec
            .list_product_process_executions(repo_id, params.repository_change_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to list product-process executions: {error}"), None))?;
        Ok(Json(serde_json::json!({"executions": executions})))
    }

    /// `release-why-allowed` (REQ-RWA-004): the answer REST gives at `/repos/{id}/changes/{change_id}/release-explanation`.
    pub(crate) async fn explain_change_release_impl(&self, params: ExplainChangeReleaseParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "explain_change_release")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request("repository change is not readable", None))?;
        // `i64` like the other `limit` parameters: a client that types an `integer` schema sends it as a number.
        let limit = params.limit.map(|limit| usize::try_from(limit).unwrap_or(0));
        let explanation = self
            .spec
            .explain_change_release(repo_id, params.repository_change_id, limit)
            .await
            .map_err(|error| match error {
                common::Error::NotFound(_) => McpError::invalid_params("repository change not found", None),
                common::Error::InvalidInput(message) => McpError::invalid_params(message, None),
                other => McpError::internal_error(format!("failed to explain the release of the change: {other}"), None),
            })?;
        serde_json::to_value(explanation).map(Json).map_err(|error| McpError::internal_error(format!("failed to encode the explanation: {error}"), None))
    }

    pub(crate) async fn list_product_process_definitions_impl(&self, params: ListProductProcessDefinitionsParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "list_product_process_definitions")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request("repository is not readable", None))?;
        let definitions = self
            .spec
            .get_process_definitions(repo_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to list product-process definitions: {error}"), None))?;
        Ok(Json(serde_json::json!({"definitions": definitions})))
    }

    pub(crate) async fn start_product_process_execution_impl(&self, params: StartProductProcessExecutionParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "start_product_process_execution")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Write)
            .await
            .map_err(|_| McpError::invalid_request("repository change is not writable", None))?;
        let started = match (params.session_id, params.source_conversation_session_id, params.source_sha.as_deref(), params.instruction.as_deref()) {
            (Some(session_id), None, Some(source_sha), Some(instruction)) => self.spec.start_git_discovery_execution(
                repo_id, params.repository_change_id, &params.process_slug, &params.idempotency_key,
                Some(session_id), None, source_sha, instruction, &claims.subject,
            ).await,
            (None, source_session_id, Some(source_sha), Some(instruction)) => self.spec.start_git_discovery_execution(
                repo_id, params.repository_change_id, &params.process_slug, &params.idempotency_key,
                None, source_session_id, source_sha, instruction, &claims.subject,
            ).await,
            (None, None, None, None) => self.spec.start_product_process_execution(
                repo_id, params.repository_change_id, &params.process_slug, &params.idempotency_key, &claims.subject,
            ).await,
            _ => Err(common::Error::InvalidInput("Git Discovery Start needs one source context, source_sha and instruction together".into())),
        };
        let (execution, created) = started.map_err(Self::map_conversation_error)?;
        Ok(Json(serde_json::json!({"execution": execution, "created": created})))
    }

    pub(crate) async fn command_product_process_execution_impl(&self, params: ProductProcessExecutionCommandParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "command_product_process_execution")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await
            .map_err(|_| McpError::invalid_request("repository change is not writable", None))?;
        let execution = self.spec.command_product_process_execution(
            repo_id, params.repository_change_id, params.execution_id, &params.action,
            &params.idempotency_key, params.expected_revision, &params.reason, &claims.subject,
        ).await.map_err(Self::map_conversation_error)?;
        Ok(Json(serde_json::json!({"execution": execution})))
    }

    pub(crate) async fn link_task_to_product_process_execution_impl(&self, params: LinkTaskToProductProcessExecutionParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "link_task_to_product_process_execution")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await
            .map_err(|_| McpError::invalid_request("repository task is not writable", None))?;
        let mut tx = self.db_pool.begin().await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let row: Option<(Option<Uuid>, Option<Uuid>, Uuid, String)> = sqlx::query_as(
            "SELECT t.repository_change_id, t.product_process_execution_id, e.repository_change_id, e.status
               FROM agent_task t JOIN product_process_execution e ON e.id = $2 AND e.repo_id = $3
              WHERE t.id = $1 AND t.repo_id = $3 FOR UPDATE OF t FOR SHARE OF e",
        ).bind(params.task_id).bind(params.execution_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let Some((task_change, existing, execution_change, execution_status)) = row else { return Err(McpError::invalid_request("task or execution not found", None)); };
        if execution_status != "active" { return Err(McpError::invalid_request("tasks cannot be linked while the execution is pausing or paused", None)); }
        if task_change.is_none() || task_change != Some(execution_change) { return Err(McpError::invalid_request("task and execution must belong to the same repository change", None)); }
        if existing.is_some_and(|id| id != params.execution_id) { return Err(McpError::invalid_request("task is already linked to another execution", None)); }
        let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_run WHERE agent_task_id = $1 AND status IN ('created','running'))")
            .bind(params.task_id).fetch_one(&mut *tx).await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if active { return Err(McpError::invalid_request("task with an active Agent Run cannot be linked", None)); }
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2, updated_at = now() WHERE id = $1")
            .bind(params.task_id).bind(params.execution_id).execute(&mut *tx).await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        tx.commit().await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(Json(serde_json::json!({"task_id": params.task_id, "execution_id": params.execution_id})))
    }

    pub(crate) async fn get_spec_change_impl(&self, params: GetSpecChangeParams, parts: http::request::Parts) -> Result<Json<GetSpecChangeOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_spec_change").await?;
        let change = self
            .spec
            .get_change(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read spec change: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("no spec change {:?} exists", params.slug), None))?;
        let repository_changes = self
            .spec
            .list_repository_changes(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let mut lifecycle = Vec::with_capacity(repository_changes.len());
        for row in repository_changes {
            lifecycle.push(
                self.spec
                    .reconcile_repository_change(params.system_id, &params.slug, row.repo_id)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to reconcile repository change: {e}"), None))?,
            );
        }
        let snapshots = self
            .spec
            .list_change_snapshots(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read change snapshots: {e}"), None))?;
        Ok(Json(GetSpecChangeOutput {
            slug: change.slug,
            title: change.title,
            proposal: change.proposal,
            created_from_sha: change.created_from_sha,
            archived_at: change.archived_at,
            deltas: change
                .deltas
                .into_iter()
                .map(|delta| SpecChangeDeltaOutput {
                    capability_key: delta.capability_key,
                    requirement_key: delta.requirement_key,
                    operation: format!("{:?}", delta.operation).to_uppercase(),
                    name: delta.name,
                    text: delta.text,
                })
                .collect(),
            tasks: change
                .tasks
                .into_iter()
                .map(SpecChangeTaskOutput::from)
                .collect(),
            scope: lifecycle.iter().map(|progress| progress.repository_change.repo_id.as_uuid()).collect(),
            repository_changes: lifecycle
                .into_iter()
                .map(|progress| {
                    let blockers = lifecycle_blockers(&progress);
                    let repository_change = progress.repository_change;
                    RepositoryChangeOutput {
                    id: repository_change.id,
                    spec_change_id: repository_change.spec_change_id,
                    repo_id: repository_change.repo_id.as_uuid(),
                    status: repository_change.status.as_str().to_string(),
                    task_count: progress.task_count,
                    completed_task_count: progress.completed_task_count,
                    artifact_count: progress.artifact_count,
                    verified_artifact_count: progress.verified_artifact_count,
                    merge_request_count: progress.merge_request_count,
                    merged_merge_request_count: progress.merged_merge_request_count,
                    blockers,
                    }
                })
                .collect(),
            snapshots: snapshots
                .into_iter()
                .map(|snapshot| ChangeSnapshotOutput {
                    spec_change_id: snapshot.spec_change_id,
                    repo_id: snapshot.repo_id.as_uuid(),
                    base_sha: snapshot.base_sha,
                    taken_at: snapshot.taken_at,
                })
                .collect(),
        }))
    }

    pub(crate) async fn get_change_trace_impl(&self, params: GetChangeTraceParams, parts: http::request::Parts) -> Result<Json<GetChangeTraceOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_change_trace").await?;

        let source = crate::change_trace::ChangeTraceSource { spec: &self.spec, agent_tasks: self.agent_tasks.as_ref(), authorizer: self.authorizer.as_ref(), db_pool: &self.db_pool };
        crate::change_trace::read_change_trace(&source, &claims, params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read the change trace: {e}"), None))?
            .map(Json)
            .ok_or_else(|| McpError::invalid_request(format!("no spec change {:?} exists", params.slug), None))
    }

    /// The borrowed handles the shared adoption service reads and applies against — the
    /// same struct REST passes, so the two surfaces cannot disagree (REQ-MAR-003, D3).
    fn adoption_source(&self) -> crate::adoption::AdoptionSourceCtx<'_> {
        crate::adoption::AdoptionSourceCtx {
            spec: &self.spec,
            metadata: self.metadata.as_ref(),
            agent_tasks: self.agent_tasks.as_ref(),
            git_backend: self.git_backend.as_ref(),
            db_pool: &self.db_pool,
        }
    }

    pub(crate) async fn adopt_spec_change_impl(&self, params: AdoptSpecChangeParams, parts: http::request::Parts) -> Result<Json<AdoptSpecChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Write, "adopt_spec_change").await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "adopt_spec_change", path: None, resource_ref: "" }).await?;

        let applied = crate::adoption::apply_adoption(&self.adoption_source(), &claims.subject, params.system_id, &params.slug, repo_id, Some(crate::adoption::AdoptionApplyPin { pinned_commit: params.pinned_commit }))
            .await
            .map_err(Self::map_task_error)?;
        Ok(Json(AdoptSpecChangeOutput {
            repo_id: applied.repository_change.repo_id.as_uuid(),
            repository_change_id: applied.repository_change.id,
            repository_change_status: applied.repository_change.status.as_str().to_string(),
            tasks: applied.tasks.into_iter().map(Into::into).collect(),
        }))
    }

    pub(crate) async fn preview_spec_change_adoption_impl(&self, params: PreviewSpecChangeAdoptionParams, parts: http::request::Parts) -> Result<Json<crate::adoption::AdoptionPreview>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "preview_spec_change_adoption").await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "preview_spec_change_adoption", path: None, resource_ref: "" }).await?;

        let preview = crate::adoption::preview_adoption(&self.adoption_source(), params.system_id, &params.slug, repo_id).await.map_err(Self::map_task_error)?;
        Ok(Json(preview))
    }

    pub(crate) async fn ensure_operations_change_impl(&self, params: EnsureOperationsChangeParams, parts: http::request::Parts) -> Result<Json<EnsureOperationsChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "ensure_operations_change", path: None, resource_ref: "" }).await?;
        let operations = self
            .spec
            .ensure_operations_change(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to ensure the operations change: {e}"), None))?;
        Ok(Json(EnsureOperationsChangeOutput { repo_id: params.repo_id, repository_change_id: operations.id }))
    }

    pub(crate) async fn list_change_tasks_impl(&self, params: ListChangeTasksParams, parts: http::request::Parts) -> Result<Json<ListChangeTasksOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "list_change_tasks").await?;
        let repository_changes = self
            .spec
            .list_repository_changes(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let change = self
            .spec
            .get_change(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read spec change: {e}"), None))?;
        let mut repositories = Vec::new();
        for repository_change in repository_changes {
            if self.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_err() {
                continue;
            }
            let tasks = self
                .agent_tasks
                .list_for_repo(repository_change.repo_id, None)
                .await
                .map_err(Self::map_task_error)?
                .into_iter()
                .filter(|task| task.repository_change_id == Some(repository_change.id))
                .map(|task| {
                    let line = task.spec_change_task_id.and_then(|id| change.as_ref()?.task(id));
                    let (number, fields) = (line.and_then(|l| l.number.clone()), line.map(|l| l.fields.clone()));
                    ChangeTaskOutput { task: task.into(), number, fields }
                })
                .collect();
            repositories.push(ChangeRepositoryTasksOutput {
                repo_id: repository_change.repo_id.as_uuid(),
                repository_change_id: repository_change.id,
                repository_change_status: repository_change.status.as_str().to_string(),
                tasks,
            });
        }
        Ok(Json(ListChangeTasksOutput { slug: params.slug, repositories }))
    }

    pub(crate) async fn get_work_graph_impl(&self, params: GetWorkGraphParams, parts: http::request::Parts) -> Result<Json<spec::WorkGraph>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_work_graph").await?;
        let repository_changes = self
            .spec
            .list_repository_changes(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let mut readable = std::collections::HashSet::new();
        for repository_change in repository_changes {
            if self.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_ok() {
                readable.insert(repository_change.repo_id);
            }
        }
        match self.spec.work_graph(params.system_id, &params.slug, &readable).await {
            Ok(Some(graph)) => Ok(Json(graph)),
            Ok(None) => Err(McpError::invalid_request(format!("no change {:?} in this System", params.slug), None)),
            Err(e) => Err(McpError::internal_error(format!("failed to read the graph of change {:?}: {e}", params.slug), None)),
        }
    }

    /// REQ-MRO-001, REQ-MRO-002: the merge requests of a change as one set read from the trace its tasks left. The same members as the REST route (they
    /// come from the same `SpecStore::traced_merge_requests`) and the same readiness (`spec::change_set::readiness`). The platform does not merge
    /// a set through this surface: the merge is a person's.
    pub(crate) async fn get_change_set_impl(&self, params: GetChangeSetParams, parts: http::request::Parts) -> Result<Json<GetChangeSetOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_change_set").await?;
        let repositories = match self.spec.traced_merge_requests(params.system_id, &params.slug).await {
            Ok(Some(repositories)) => repositories,
            Ok(None) => return Err(McpError::invalid_request(format!("no change {:?} in this System", params.slug), None)),
            Err(e) => return Err(McpError::internal_error(format!("failed to read the merge requests of change {:?}: {e}", params.slug), None)),
        };
        let mut members = Vec::new();
        let mut facts = Vec::new();
        let mut omitted_repositories = 0usize;
        for repository in repositories {
            let (repository_change_id, repo_id) = (repository.repository_change_id, repository.repo_id);
            if self.authorizer.enforce(&claims, Resource::Repository(RepoId::new(repo_id)), Action::Read).await.is_err() {
                omitted_repositories += 1;
                continue;
            }
            let mut live = false;
            for merge_request in repository.merge_requests {
                live |= merge_request.status != "closed";
                // An open merge request is judged by the gate, the one `get_merge_request` reports; a merged or closed one needs no verdict.
                let mut is_draft = false;
                let gate = if matches!(merge_request.status.as_str(), "merged" | "closed") {
                    None
                } else {
                    Some(match self.merge_requests.get(merge_request.id).await {
                        Ok(mr) => {
                            is_draft = mr.is_draft;
                            match self.evaluate_merge_gate(&mr).await {
                                Ok(decision) => spec::change_set::GateVerdict { allowed: decision.allowed, reasons: decision.reasons },
                                Err(e) => spec::change_set::GateVerdict { allowed: false, reasons: vec![format!("the merge gate could not be evaluated: {e}")] },
                            }
                        }
                        Err(e) => spec::change_set::GateVerdict { allowed: false, reasons: vec![format!("this repository's merge request could not be read: {e}")] },
                    })
                };
                facts.push(spec::change_set::SetMember { repo_id, merge_request_id: Some(merge_request.id), merge_request_status: Some(merge_request.status.clone()), is_draft, gate });
                members.push(ChangeSetMemberOutput { repo_id, repository_change_id, merge_request_id: merge_request.id, merge_request_status: merge_request.status, target_branch: merge_request.target_branch });
            }
            // A repository with no merge request that is still alive has not landed yet, and the set says so.
            if !live {
                facts.push(spec::change_set::SetMember { repo_id, merge_request_id: None, merge_request_status: None, is_draft: false, gate: None });
            }
        }
        let (readiness, outstanding) = spec::change_set::readiness(&facts, spec::change_set::ClosedMergeRequest::Ignored);
        let outstanding = outstanding.into_iter().map(|entry| ChangeSetOutstandingOutput { repo_id: entry.repo_id, state: entry.state, reasons: entry.reasons }).collect();
        Ok(Json(GetChangeSetOutput { slug: params.slug, readiness, members, outstanding, omitted_repositories }))
    }

    pub(crate) async fn ensure_system_for_repository_impl(&self, params: EnsureSystemForRepositoryParams, parts: http::request::Parts) -> Result<Json<EnsureSystemForRepositoryOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Admin, tool: "ensure_system_for_repository", path: None, resource_ref: "" }).await?;
        let parent_org_id = params.parent_org_id.map(OrgId::new);
        if let Some(parent_org_id) = parent_org_id {
            self.authorizer.enforce(&claims, Resource::Organization(parent_org_id), Action::Admin).await.map_err(|e| {
                McpError::invalid_request(format!("parent_org_id {parent_org_id}: {e} -- creating a System under an existing org needs admin on that org, the same rule POST /orgs itself uses for a sub-org"), None)
            })?;
        }

        let existing = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to check existing System membership: {e}"), None))?;
        if let Some(membership) = existing.iter().find(|m| m.role == SystemRepositoryRole::Spec).or_else(|| existing.first()) {
            let org = self
                .organizations
                .get_organization(membership.system_id)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to resolve existing System: {e}"), None))?;
            return Ok(Json(EnsureSystemForRepositoryOutput {
                system_id: membership.system_id.as_uuid(),
                system_slug: org.slug.as_str().to_string(),
                created: false,
                authoring_notes: SPEC_AUTHORING_NOTES.to_string(),
            }));
        }

        let repo = self
            .metadata
            .get_repository(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to resolve repository: {e}"), None))?;
        let default_slug: String = repo.path.as_str().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let slug = OrgSlug::new(params.system_slug.unwrap_or_else(|| format!("{default_slug}_spec")))
            .map_err(|e| McpError::invalid_request(format!("invalid system_slug: {e}"), None))?;
        let name = params.system_name.unwrap_or_else(|| format!("{} System", repo.path));

        let system_id = OrgId::generate();
        let org = self
            .organizations
            .create_organization(system_id, parent_org_id, &name, slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to create System: {e}"), None))?;

        // The bootstrap grant -- mirrors `orgs::create_org`'s own "only a
        // *root* org needs one" rule exactly: a sub-org under
        // `parent_org_id` already inherits the caller's standing from
        // whatever ancestor binding satisfied the `Admin` check above
        // (casbin's most-specific-wins ancestry, `ARCHITECTURE.md` §4.4a),
        // so granting Owner again here would be redundant, and for a root
        // org it is the only thing that keeps a freshly created System
        // from being one no one -- including its creator -- can do
        // anything in.
        if parent_org_id.is_none()
            && let Err(e) = self.role_bindings.create_binding(Uuid::new_v4(), system_id, &claims.subject, Role::Owner, Effect::Allow).await
        {
            tracing::error!(error = %e, system_id = %system_id, subject = %claims.subject, "created a System but failed to grant its creator Owner");
            return Err(McpError::internal_error(format!("created the System but failed to grant ownership: {e}"), None));
        }
        if let Err(e) = self.authorizer.invalidate(&org.path).await {
            tracing::error!(error = %e, org_path = %org.path, "failed to invalidate this node's authorization cache after creating a System");
        }

        self.organizations
            .update_project_fields(system_id, OrgKind::System, None)
            .await
            .map_err(|e| McpError::internal_error(format!("created the System but failed to mark it as kind SYSTEM: {e}"), None))?;
        self.system_repositories
            .add(system_id, repo_id, SystemRepositoryRole::Spec)
            .await
            .map_err(|e| McpError::internal_error(format!("created the System but failed to register the repository into it: {e}"), None))?;

        Ok(Json(EnsureSystemForRepositoryOutput {
            system_id: system_id.as_uuid(),
            system_slug: org.slug.as_str().to_string(),
            created: true,
            authoring_notes: SPEC_AUTHORING_NOTES.to_string(),
        }))
    }
}
