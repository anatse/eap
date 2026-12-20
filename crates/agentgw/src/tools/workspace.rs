//! The bodies of the tools about workspaces, their branches, impact and context, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    async fn ensure_workspace_target_continuous(&self, spec_change_id: Uuid, repo_id: RepoId) -> Result<(), McpError> {
        let snapshot: Option<(String, Option<String>, Option<Uuid>, bool)> = sqlx::query_as(
            "SELECT base_sha, target_ref, binding_generation_id, sources_pinned FROM spec_change_snapshot WHERE spec_change_id = $1 AND repo_id = $2",
        )
        .bind(spec_change_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
        .map_err(|error| McpError::internal_error(format!("failed to read workspace target snapshot: {error}"), None))?;
        let Some((base_sha, Some(target_ref), generation_id, sources_pinned)) = snapshot else { return Ok(()); };
        if !sources_pinned {
            return Err(McpError::invalid_request(format!("snapshot for repository {repo_id} predates pinned source provenance; workspace writes are blocked"), None));
        }
        if let Some(generation_id) = generation_id {
            let continuity: Option<String> = sqlx::query_scalar("SELECT continuity FROM system_line_binding_generation WHERE id = $1")
                .bind(generation_id).fetch_optional(&self.db_pool).await
                .map_err(|error| McpError::internal_error(format!("failed to inspect workspace target generation: {error}"), None))?;
            if continuity.as_deref() != Some("CONTINUOUS") {
                return Err(McpError::invalid_request(format!("pinned target {target_ref:?} in repository {repo_id} has broken continuity; owner confirmation is required"), None));
            }
        }
        let refs = self.git_backend.list_refs(repo_id).await
            .map_err(|error| McpError::internal_error(format!("failed to inspect pinned target in repository {repo_id}: {error}"), None))?;
        let target = refs.iter().find(|reference| reference.name == target_ref)
            .ok_or_else(|| McpError::invalid_request(format!("pinned target {target_ref:?} is missing in repository {repo_id}"), None))?;
        let baseline = common::Oid::new(base_sha)
            .map_err(|_| McpError::internal_error(format!("workspace baseline for repository {repo_id} is not a valid oid"), None))?;
        if target.target != baseline {
            let merge_base = self.git_backend.merge_base(repo_id, baseline.clone(), target.target.clone(), None).await
                .map_err(|error| McpError::invalid_request(format!("cannot prove continuity of pinned target {target_ref:?} in repository {repo_id}: {error}"), None))?;
            if merge_base != baseline {
                return Err(McpError::invalid_request(format!("pinned target {target_ref:?} in repository {repo_id} moved outside the snapshotted history; confirm a new target before writing"), None));
            }
        }
        Ok(())
    }

    pub(crate) async fn create_or_resume_workspace_branch(&self, claims: &Claims, workspace_id: Uuid, repo_id: RepoId, branch_name: &str, baseline_sha: Option<&str>) -> Result<(), McpError> {
        self.authorize_tool(claims, repo_id, Action::Write, "create_workspace", None).await?;
        let Some(baseline_sha) = baseline_sha else { return Err(McpError::invalid_request(format!("repository {repo_id} has no immutable snapshot baseline"), None)); };
        let baseline = common::Oid::new(baseline_sha.to_string()).map_err(|_| McpError::invalid_request(format!("snapshot baseline for repository {repo_id} is not a valid oid"), None))?;
        let ref_name = format!("refs/heads/{branch_name}");
        let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to inspect repository {repo_id} refs: {e}"), None))?;
        let recorded_status: Option<String> = sqlx::query_scalar("SELECT status FROM agent_workspace_repository WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to inspect workspace branch ownership: {error}"), None))?;
        if let Some(existing) = refs.iter().find(|reference| reference.name == ref_name) {
            if existing.target == baseline || recorded_status.as_deref() == Some("CREATED") {
                if recorded_status.as_deref() != Some("CREATED") { self.mark_workspace_branch_created(workspace_id, repo_id, baseline_sha).await?; }
                return Ok(());
            }
            return Err(McpError::invalid_request(format!("branch {branch_name:?} already exists at a different commit in repository {repo_id}"), None));
        }
        if recorded_status.as_deref() == Some("CREATED") {
            return Err(McpError::invalid_request(format!("recorded workspace branch {branch_name:?} is missing in repository {repo_id}; refusing to recreate it"), None));
        }
        let zero = common::Oid::new("0".repeat(40)).expect("zero oid is valid");
        match self.git_backend.update_ref(repo_id, &ref_name, zero, baseline.clone()).await {
            Ok(()) => { self.mark_workspace_branch_created(workspace_id, repo_id, baseline_sha).await?; Ok(()) }
            Err(error) => {
                let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("branch creation failed and ref recheck failed: {e}"), None))?;
                if refs.iter().any(|reference| reference.name == ref_name && reference.target == baseline) { self.mark_workspace_branch_created(workspace_id, repo_id, baseline_sha).await?; Ok(()) }
                else { Err(McpError::invalid_request(format!("failed to create workspace branch in repository {repo_id}: {error}"), None)) }
            }
        }
    }

    pub(crate) async fn mark_workspace_branch_created(&self, workspace_id: Uuid, repo_id: RepoId, baseline_sha: &str) -> Result<(), McpError> {
        sqlx::query("UPDATE agent_workspace_repository SET status = 'CREATED', baseline_sha = $3, error = NULL, updated_at = now() WHERE workspace_id = $1 AND repo_id = $2").bind(workspace_id).bind(repo_id.as_uuid()).bind(baseline_sha).execute(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to persist created workspace branch: {e}"), None))?;
        Ok(())
    }

    pub(crate) async fn record_workspace_branch_failure(&self, workspace_id: Uuid, repo_id: RepoId, error: &McpError) -> Result<(), McpError> {
        sqlx::query("UPDATE agent_workspace_repository SET status = 'FAILED', error = $3, updated_at = now() WHERE workspace_id = $1 AND repo_id = $2").bind(workspace_id).bind(repo_id.as_uuid()).bind(error.to_string()).execute(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to persist workspace branch failure: {e}"), None))?;
        Ok(())
    }

    pub(crate) async fn read_workspace_output(&self, workspace_id: Uuid) -> Result<GetWorkspaceOutput, McpError> {
        type WorkspaceRow = (Uuid, Uuid, String, String, String, String);
        let (id, system_id, slug, workspace_key, branch_prefix, _status): WorkspaceRow = sqlx::query_as("SELECT w.id, w.system_id, c.slug, w.workspace_key, w.branch_prefix, w.status FROM agent_workspace w JOIN spec_change c ON c.id = w.spec_change_id WHERE w.id = $1").bind(workspace_id).fetch_optional(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to read workspace: {e}"), None))?.ok_or_else(|| McpError::invalid_request(format!("no workspace {} exists", workspace_id), None))?;
        type BranchRow = (Uuid, Uuid, String, Option<String>, String, Option<String>, Option<Uuid>, Option<String>, Option<String>);
        let rows: Vec<BranchRow> = sqlx::query_as("SELECT repo_id, repository_change_id, branch_name, baseline_sha, status, error, merge_request_id, mr_status, mr_error FROM agent_workspace_repository WHERE workspace_id = $1 ORDER BY repo_id").bind(workspace_id).fetch_all(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to read workspace branches: {e}"), None))?;
        // Branch-creation readiness only -- deliberately independent of
        // `mr_status` (design.md Р3/Р4): merge-request opening and set
        // readiness are 1.2/1.3's own concern, computed live from the
        // merge requests themselves, never cached onto this workspace row.
        let statuses: Vec<&str> = rows.iter().map(|row| row.4.as_str()).collect();
        let status = if statuses.iter().all(|value| *value == "CREATED") { "READY" } else if statuses.iter().all(|value| *value == "PENDING") { "CREATING" } else if statuses.iter().all(|value| *value == "FAILED") { "FAILED" } else { "PARTIAL" };
        sqlx::query("UPDATE agent_workspace SET status = $2, updated_at = now() WHERE id = $1").bind(workspace_id).bind(status).execute(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to update workspace status: {e}"), None))?;
        Ok(GetWorkspaceOutput { workspace_id: id, system_id, slug, workspace_key, branch_prefix, status: status.to_string(), repositories: rows.into_iter().map(|(repo_id, repository_change_id, branch_name, baseline_sha, status, error, merge_request_id, mr_status, mr_error)| WorkspaceBranchOutput { repo_id, repository_change_id, branch_name, baseline_sha, status, error, merge_request_id, mr_status, mr_error }).collect() })
    }

    pub(crate) async fn read_workspace_output_for_claims(&self, claims: &Claims, workspace_id: Uuid) -> Result<GetWorkspaceOutput, McpError> {
        let mut output = self.read_workspace_output(workspace_id).await?;
        let mut readable = Vec::with_capacity(output.repositories.len());
        for repository in output.repositories {
            if self.authorizer.enforce(claims, Resource::Repository(RepoId::new(repository.repo_id)), Action::Read).await.is_ok() { readable.push(repository); }
        }
        output.repositories = readable;
        Ok(output)
    }

    pub(crate) async fn commit_workspace_changes_impl(&self, params: CommitWorkspaceChangesParams, parts: http::request::Parts) -> Result<Json<CommitWorkspaceChangesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        if params.files.is_empty() {
            return Err(McpError::invalid_request("files must not be empty", None));
        }
        for file in &params.files {
            self.authorize_tool(
                &claims,
                repo_id,
                Action::Write,
                "commit_workspace_changes",
                Some(&file.path),
            )
            .await?;
        }

        self.validate_agent_run(repo_id, Some(params.agent_run_id), &claims.subject, claims.agent_scope.agent_run_id)
            .await?;
        let run = self
            .agent_runs
            .get(params.agent_run_id)
            .await
            .map_err(Self::map_agent_run_error)?;
        let (repository_change_id, branch_name, _baseline_sha, branch_status, spec_change_id):
            (Uuid, String, Option<String>, String, Uuid) = sqlx::query_as(
                "SELECT awr.repository_change_id, awr.branch_name, awr.baseline_sha, awr.status, aw.spec_change_id
                 FROM agent_workspace_repository awr
                 JOIN agent_workspace aw ON aw.id = awr.workspace_id
                 WHERE awr.workspace_id = $1 AND awr.repo_id = $2 AND aw.created_by = $3",
            )
            .bind(params.workspace_id)
            .bind(repo_id.as_uuid())
            .bind(&claims.subject)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| {
                McpError::internal_error(
                    format!("failed to resolve owned workspace branch: {error}"),
                    None,
                )
            })?
            .ok_or_else(|| {
                McpError::invalid_request(
                    "workspace branch is not owned by this subject in this repository",
                    None,
                )
            })?;
        if branch_status != "CREATED" {
            return Err(McpError::invalid_request(
                format!("workspace branch is not ready (status: {branch_status})"),
                None,
            ));
        }
        let _ref_lock = metadata::ref_lock::acquire(&self.db_pool, repo_id.as_uuid()).await
            .map_err(|error| McpError::internal_error(format!("failed to lock repository {repo_id} refs: {error}"), None))?;
        self.ensure_workspace_target_continuous(spec_change_id, repo_id).await?;
        if run.repository_change_id != Some(repository_change_id) {
            return Err(McpError::invalid_request(
                "agent run is not assigned to this workspace repository change",
                None,
            ));
        }
        if let Some(agent_task_id) = run.agent_task_id {
            self.validate_artifact_trace(
                repo_id,
                Some(repository_change_id),
                Some(agent_task_id),
            )
            .await?;
        }

        let trace_policy_source = self
            .enforce_agent_write_trace(repo_id, kind, Some(params.agent_run_id), Some(repository_change_id), run.agent_task_id)
            .await?;

        let (paths, contains_deletion, contains_binary, changes_permission_mode) = policy_file_facts(&params.files);
        self.enforce_run_policy(
            params.agent_run_id,
            &claims.subject,
            "commit_workspace_changes",
            &paths,
            contains_deletion,
            contains_binary,
            changes_permission_mode,
        )
        .await?;

        let expected_old_sha = common::Oid::new(params.expected_old_sha.clone())
            .map_err(|_| McpError::invalid_request("expected_old_sha must be a valid commit sha", None))?;
        let default_branch = self.git_backend.resolve_head(repo_id).await.map_err(|error| {
            McpError::internal_error(format!("failed to resolve repository HEAD: {error}"), None)
        })?;
        if default_branch.as_deref() == Some(branch_name.as_str()) {
            return Err(McpError::invalid_request(
                "workspace branch cannot be the repository default branch",
                None,
            ));
        }
        let ref_name = format!("refs/heads/{branch_name}");
        let refs = self
            .git_backend
            .list_refs(repo_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to inspect workspace branch: {error}"), None))?;
        let current = refs
            .iter()
            .find(|reference| reference.name == ref_name)
            .map(|reference| reference.target.clone())
            .ok_or_else(|| McpError::invalid_request("workspace branch does not exist", None))?;
        if current != expected_old_sha {
            return Err(McpError::invalid_request(
                format!(
                    "expected_old_sha does not match workspace branch tip (current: {current})"
                ),
                None,
            ));
        }

        let ops = file_ops(&params.files)?;
        let new_tree = self
            .git_backend
            .write_tree_with_files(repo_id, expected_old_sha.clone(), &ops)
            .await
            .map_err(|error| {
                McpError::invalid_request(
                    format!("failed to build workspace correction tree: {error}"),
                    None,
                )
            })?;
        let commit = self
            .git_backend
            .create_commit(
                repo_id,
                new_tree,
                std::slice::from_ref(&expected_old_sha),
                git::Signature {
                    name: params.author_name,
                    email: params.author_email,
                },
                &params.message,
            )
            .await
            .map_err(|error| {
                McpError::internal_error(
                    format!("failed to create workspace correction commit: {error}"),
                    None,
                )
            })?;
        self.git_backend
            .update_ref(repo_id, &ref_name, expected_old_sha.clone(), commit.clone())
            .await
            .map_err(|error| {
                McpError::invalid_request(
                    format!("workspace branch changed before correction could be applied: {error}"),
                    None,
                )
            })?;

        let meta = ProvenanceMeta {
            model_id: params.model_id,
            session_id: Self::session_id_header(&parts),
            prompt_hash: params.prompt_hash,
            repository_change_id: Some(repository_change_id),
            agent_task_id: run.agent_task_id,
            agent_run_id: Some(params.agent_run_id),
            commit_sha: Some(commit.to_string()),
            trace_policy_source,
            ..Default::default()
        };
        self.record_provenance(
            repo_id,
            &claims.subject,
            kind,
            "commit_workspace_changes",
            &commit.to_string(),
            None,
            &meta,
        )
        .await;

        Ok(Json(CommitWorkspaceChangesOutput {
            workspace_id: params.workspace_id,
            commit: commit.to_string(),
            branch: branch_name,
            previous_commit: expected_old_sha.to_string(),
        }))
    }

    pub(crate) async fn get_impact_impl(&self, params: GetImpactParams, parts: http::request::Parts) -> Result<Json<ImpactAnalysisOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "get_impact")?;
        let result = self
            .impact_analysis
            .analyze(&claims, RepoId::new(params.repo_id), &params.path)
            .await
            .map_err(|error| match error {
                common::Error::Forbidden(_) => McpError::invalid_request("impact target is not readable", None),
                other => McpError::internal_error(format!("impact analysis failed: {other}"), None),
            })?;
        Ok(Json(result))
    }

    pub(crate) async fn get_workspace_status_impl(&self, params: GetWorkspaceStatusParams, parts: http::request::Parts) -> Result<Json<GetWorkspaceStatusOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_workspace_status").await?;
        let repository_changes = self
            .spec
            .list_repository_changes(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let snapshots = self
            .spec
            .list_change_snapshots(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read workspace snapshot: {e}"), None))?;
        let baselines: HashMap<Uuid, String> = snapshots.into_iter().map(|snapshot| (snapshot.repo_id.as_uuid(), snapshot.base_sha)).collect();
        let mut repositories = Vec::new();
        for repository_change in repository_changes {
            if self.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_err() {
                continue;
            }
            let default_branch = self
                .git_backend
                .resolve_head(repository_change.repo_id)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to resolve repository default branch: {e}"), None))?;
            let current_sha = if let Some(branch) = &default_branch {
                let ref_name = format!("refs/heads/{branch}");
                self.git_backend
                    .list_refs(repository_change.repo_id)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to list repository refs: {e}"), None))?
                    .into_iter()
                    .find(|reference| reference.name == ref_name)
                    .map(|reference| reference.target.to_string())
            } else {
                None
            };
            let baseline_sha = baselines.get(&repository_change.repo_id.as_uuid()).cloned();
            let diverged = workspace_diverged(baseline_sha.as_deref(), current_sha.as_deref());
            repositories.push(WorkspaceRepositoryStatusOutput {
                repo_id: repository_change.repo_id.as_uuid(),
                repository_change_id: repository_change.id,
                repository_change_status: repository_change.status.as_str().to_string(),
                default_branch,
                baseline_sha,
                current_sha,
                diverged,
            });
        }
        Ok(Json(GetWorkspaceStatusOutput { slug: params.slug, repositories }))
    }

    pub(crate) async fn create_workspace_impl(&self, params: CreateWorkspaceParams, parts: http::request::Parts) -> Result<Json<CreateWorkspaceOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Write, "create_workspace").await?;
        validate_workspace_component(&params.workspace_key, "workspace_key")?;
        let branch_prefix = params.branch_prefix.unwrap_or_else(|| "agent/workspace".to_string());
        validate_workspace_branch_prefix(&branch_prefix)?;
        let line_key = match params.line_key.as_deref() {
            Some(line_key) => line_key.to_owned(),
            None => sqlx::query_scalar::<_, Option<String>>(
                "SELECT selected.line_key FROM spec_change c \
                 LEFT JOIN system_line selected ON selected.id = c.active_target_line_id \
                 WHERE c.system_id = $1 AND c.slug = $2 \
                   AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy')",
            )
            .bind(params.system_id).bind(&params.slug).fetch_optional(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve workspace target line: {e}"), None))?
            .flatten().unwrap_or_else(|| "legacy".to_string()),
        };
        if line_key != "legacy" && line_key != "main" && (!line_key.starts_with("refs/heads/") || line_key.len() == "refs/heads/".len()) {
            return Err(McpError::invalid_request("line_key must be main, legacy, or a full refs/heads/... name", None));
        }
        let line_id: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2")
            .bind(params.system_id).bind(&line_key).fetch_optional(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve workspace line: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("no development line {line_key:?} exists"), None))?;
        let change: Option<(Uuid, String, Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT c.id, c.historical_target_state, c.line_id, c.active_target_line_id \
             FROM spec_change c WHERE c.system_id = $1 AND c.slug = $2 AND ( \
                 c.line_id = $3 OR (c.active_target_line_id = $3 \
                   AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') \
                   AND NOT EXISTS (SELECT 1 FROM spec_change selected \
                                   WHERE selected.system_id = $1 AND selected.slug = $2 \
                                     AND selected.line_id = $3)))",
        )
        .bind(params.system_id).bind(&params.slug).bind(line_id).fetch_optional(&self.db_pool).await
        .map_err(|e| McpError::internal_error(format!("failed to resolve workspace change identity: {e}"), None))?;
        let (spec_change_id, historical_state, original_line_id, active_target) = change
            .ok_or_else(|| McpError::invalid_request(format!("no spec change {:?} exists on line {line_key:?}", params.slug), None))?;
        if (historical_state == "UNCERTAIN" && active_target != Some(line_id)) || active_target.is_some_and(|target| target != line_id && target != original_line_id) {
            return Err(McpError::invalid_request("workspace creation is blocked until the change target is owner-confirmed for the selected line", None));
        }
        let repository_changes = self.spec.list_repository_changes_for_line(params.system_id, &line_key, &params.slug).await
            .map_err(|e| McpError::internal_error(format!("failed to read workspace scope: {e}"), None))?;
        if repository_changes.is_empty() {
            return Err(McpError::invalid_request("this change has no implementation repositories in scope", None));
        }
        for repository_change in &repository_changes {
            self.authorize_tool(&claims, repository_change.repo_id, Action::Write, "create_workspace", None).await?;
        }
        let mut locked_repositories: Vec<Uuid> = repository_changes.iter().map(|change| change.repo_id.as_uuid()).collect();
        locked_repositories.sort_unstable();
        locked_repositories.dedup();
        let mut _ref_locks = Vec::with_capacity(locked_repositories.len());
        for repo_id in locked_repositories {
            _ref_locks.push(metadata::ref_lock::acquire(&self.db_pool, repo_id).await
                .map_err(|error| McpError::internal_error(format!("failed to lock repository {repo_id} refs: {error}"), None))?);
        }
        let mut snapshots = self.spec.list_change_snapshots_for_line(params.system_id, &line_key, &params.slug).await
            .map_err(|e| McpError::internal_error(format!("failed to read workspace snapshots: {e}"), None))?;
        if snapshots.is_empty() {
            let snapshot_params = SpecChangeSnapshotParams { system_id: params.system_id, slug: params.slug.clone(), line_key: Some(line_key.clone()) };
            let inputs = self.spec_change_snapshot_inputs(&snapshot_params, &parts, &claims, kind, Action::Write, "create_workspace").await?;
            snapshots = self.spec.create_change_snapshot(params.system_id, &line_key, &params.slug, &inputs).await
                .map_err(|error| McpError::invalid_request(format!("failed to pin workspace snapshot: {error}"), None))?;
        }
        let baselines: HashMap<Uuid, (String, Option<String>)> = snapshots.into_iter().map(|snapshot| (snapshot.repo_id.as_uuid(), (snapshot.base_sha, snapshot.target_ref))).collect();
        if repository_changes.iter().any(|change| !baselines.contains_key(&change.repo_id.as_uuid())) {
            return Err(McpError::invalid_request("workspace snapshot does not cover every repository in the change scope", None));
        }
        for repository_change in &repository_changes {
            self.ensure_workspace_target_continuous(spec_change_id, repository_change.repo_id).await?;
        }
        let workspace_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by) \
             VALUES ($1, $2, $3, $4, $5, 'CREATING', $6) \
             ON CONFLICT (system_id, spec_change_id, workspace_key) DO UPDATE SET updated_at = now() RETURNING id",
        ).bind(Uuid::new_v4()).bind(params.system_id).bind(spec_change_id).bind(&params.workspace_key).bind(&branch_prefix).bind(&claims.subject)
            .fetch_one(&self.db_pool).await.map_err(|e| McpError::internal_error(format!("failed to create workspace identity: {e}"), None))?;
        let stored_prefix: String = sqlx::query_scalar("SELECT branch_prefix FROM agent_workspace WHERE id = $1").bind(workspace_id).fetch_one(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to read workspace identity: {e}"), None))?;
        if stored_prefix != branch_prefix {
            return Err(McpError::invalid_request(format!("workspace_key {:?} already belongs to a workspace with branch_prefix {:?}", params.workspace_key, stored_prefix), None));
        }
        let branch_name = format!("{stored_prefix}/{}/{workspace_id}", params.slug);
        for repository_change in &repository_changes {
            sqlx::query(
                "INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, baseline_sha, status) \
                 VALUES ($1, $2, $3, $4, $5, 'PENDING') \
                 ON CONFLICT (workspace_id, repo_id) DO UPDATE SET baseline_sha = COALESCE(agent_workspace_repository.baseline_sha, EXCLUDED.baseline_sha), updated_at = now()",
            ).bind(workspace_id).bind(repository_change.id).bind(repository_change.repo_id.as_uuid()).bind(&branch_name).bind(baselines.get(&repository_change.repo_id.as_uuid()).map(|(sha, _)| sha))
                .execute(&self.db_pool).await.map_err(|e| McpError::internal_error(format!("failed to record workspace repository: {e}"), None))?;
        }
        for repository_change in &repository_changes {
            let branch_name: String = sqlx::query_scalar("SELECT branch_name FROM agent_workspace_repository WHERE workspace_id = $1 AND repo_id = $2")
                .bind(workspace_id).bind(repository_change.repo_id.as_uuid()).fetch_one(&self.db_pool).await
                .map_err(|error| McpError::internal_error(format!("failed to resolve workspace branch name: {error}"), None))?;
            let repo_id = repository_change.repo_id;
            let baseline = baselines.get(&repo_id.as_uuid()).map(|(sha, _)| sha.clone());
            if let Err(error) = self.create_or_resume_workspace_branch(&claims, workspace_id, repo_id, &branch_name, baseline.as_deref()).await {
                self.record_workspace_branch_failure(workspace_id, repo_id, &error).await?;
            }
        }
        let output = self.read_workspace_output(workspace_id).await?;
        Ok(Json(CreateWorkspaceOutput { workspace_id: output.workspace_id, system_id: output.system_id, slug: output.slug, status: output.status, repositories: output.repositories }))
    }

    pub(crate) async fn get_workspace_impl(&self, params: GetWorkspaceParams, parts: http::request::Parts) -> Result<Json<GetWorkspaceOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        let system_id: Uuid = sqlx::query_scalar("SELECT system_id FROM agent_workspace WHERE id = $1").bind(params.workspace_id).fetch_optional(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve workspace: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("no workspace {} exists", params.workspace_id), None))?;
        self.authorize_system_tool(&claims, system_id, Action::Read, "get_workspace").await?;
        Ok(Json(self.read_workspace_output_for_claims(&claims, params.workspace_id).await?))
    }

    pub(crate) async fn get_workspace_context_impl(&self, params: GetWorkspaceContextParams, parts: http::request::Parts) -> Result<Json<GetWorkspaceContextOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        let system_id: Uuid = sqlx::query_scalar("SELECT system_id FROM agent_workspace WHERE id = $1").bind(params.workspace_id).fetch_optional(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve workspace: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("no workspace {} exists", params.workspace_id), None))?;
        self.authorize_system_tool(&claims, system_id, Action::Read, "get_workspace_context").await?;
        let workspace = self.read_workspace_output_for_claims(&claims, params.workspace_id).await?;
        let mut repositories = Vec::with_capacity(workspace.repositories.len());
        for branch in workspace.repositories {
            let repo_id = RepoId::new(branch.repo_id);
            let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to inspect workspace repository {repo_id}: {e}"), None))?;
            let current_oid = refs.iter().find(|reference| reference.name == format!("refs/heads/{}", branch.branch_name)).map(|reference| reference.target.clone());
            let (files, truncated) = match (branch.baseline_sha.as_deref(), current_oid.as_ref()) {
                (Some(baseline), Some(current)) if baseline != current.to_string() => {
                    let baseline_oid = common::Oid::new(baseline.to_string()).map_err(|_| McpError::internal_error(format!("workspace baseline for repository {repo_id} is not a valid oid"), None))?;
                    let diff = self.git_backend.diff_tree(repo_id, baseline_oid, current.clone(), git::DiffBudget::default()).await
                        .map_err(|e| McpError::internal_error(format!("failed to compute workspace diff for repository {repo_id}: {e}"), None))?;
                    (diff.files.into_iter().map(FileChangeSummary::from).collect(), diff.truncated)
                }
                _ => (Vec::new(), false),
            };
            let tasks = self.agent_tasks.list_for_repo(repo_id, None).await.map_err(Self::map_task_error)?.into_iter()
                .filter(|task| task.repository_change_id == Some(branch.repository_change_id)).map(AgentTaskOutput::from).collect();
            repositories.push(WorkspaceRepositoryContextOutput { repo_id: branch.repo_id, repository_change_id: branch.repository_change_id, branch_name: branch.branch_name, baseline_sha: branch.baseline_sha, current_sha: current_oid.map(|oid| oid.to_string()), status: branch.status, files, truncated, tasks });
        }
        Ok(Json(GetWorkspaceContextOutput { workspace_id: workspace.workspace_id, system_id: workspace.system_id, slug: workspace.slug, status: workspace.status, repositories }))
    }
}
