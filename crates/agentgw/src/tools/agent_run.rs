//! The bodies of the tools about agent runs, context packs, checkpoints and journals, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn usage_report_from_receipts(&self, run_id: Uuid) -> metadata::AgentRunUsageReport {
        let Some(ledger) = &self.model_ledger else { return metadata::AgentRunUsageReport::default() };
        let Ok(events) = ledger.usage_events_for_run(run_id).await else { return metadata::AgentRunUsageReport::default() };
        if events.is_empty() || events.iter().any(|event| event.is_unknown || event.request_state != "known" || event.input_tokens.is_none() || event.output_tokens.is_none()) {
            return metadata::AgentRunUsageReport::default();
        }
        let Some(input_tokens) = events.iter().try_fold(0_i64, |total, event| total.checked_add(event.input_tokens?)) else {
            return metadata::AgentRunUsageReport::default();
        };
        let Some(output_tokens) = events.iter().try_fold(0_i64, |total, event| total.checked_add(event.output_tokens?)) else {
            return metadata::AgentRunUsageReport::default();
        };
        metadata::AgentRunUsageReport {
            input_tokens: Some(input_tokens),
            output_tokens: Some(output_tokens),
            reported_cost_micros: None,
            usage_source: Some("model_usage_receipts".to_owned()),
        }
    }

    pub(crate) async fn prove_task_evidence_impl(&self, params: ProveTaskEvidenceParams, parts: http::request::Parts) -> Result<Json<ProveTaskEvidenceOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "prove_task_evidence", None).await?;
        self.validate_agent_run(repo_id, Some(params.agent_run_id), &claims.subject, claims.agent_scope.agent_run_id).await?;
        self.enforce_run_policy(params.agent_run_id, &claims.subject, "prove_task_evidence", &[], false, false, false).await?;
        let run = self.agent_runs.get(params.agent_run_id).await.map_err(Self::map_agent_run_error)?;
        let sha = self.resolve_ref(repo_id, &params.r#ref).await?;
        let mut output = ProveTaskEvidenceOutput { sha: sha.to_string(), checks: Vec::new(), invalid: None };
        let Some(task_id) = run.agent_task_id else { return Ok(Json(output)) };
        let declared = match declared_task_checks_at(self.git_backend.as_ref(), &self.db_pool, repo_id, task_id, &sha).await? {
            DeclaredTaskChecks::Declared(checks) => checks,
            DeclaredTaskChecks::Nothing => return Ok(Json(output)),
            DeclaredTaskChecks::Invalid(reason) => {
                output.invalid = Some(reason);
                return Ok(Json(output));
            }
        };
        if declared.is_empty() {
            return Ok(Json(output));
        }
        let Some(image) = params.image.as_deref().filter(|image| !image.is_empty()) else {
            return Err(McpError::invalid_request("the task declares checks, and running them needs a validation image", None));
        };
        let meta = ProvenanceMeta { agent_run_id: Some(run.id), ..Default::default() };
        let allocation = crate::scenario_allocation(&self.db_pool, repo_id).await;
        for (capability, execution) in declared {
            let binding = execution.binding;
            let verification_context = binding.context.clone().unwrap_or_default();
            let check_context = format!("acceptance/{}/{}", binding.scenario_key, verification_context);
            let commands: Vec<ValidationCommand> = execution
                .tasks
                .into_iter()
                .map(|task| ValidationCommand { id: task.id, task_type: task.task_type, command: task.command, contexts: task.contexts, runner: task.runner, services: task.services, image: task.image })
                .collect();
            // CAG task 3.1 (REQ-CAG-005, design D6): record the scenario's identity,
            // fingerprint and declared command, so the gate can bind this evidence to
            // exactly this scenario content on this exact SHA.
            let (canonical_scenario_id, scenario_fingerprint, command) =
                crate::acceptance_identity(&capability, &allocation, &binding.requirement_id, &binding.scenario_key, &verification_context)
                    .unwrap_or_default();
            let evidence = AcceptanceEvidence {
                workloads: Vec::new(),
                requirement_id: binding.requirement_id.clone(),
                scenario_key: binding.scenario_key.clone(),
                verification_context: verification_context.clone(),
                task_id: binding.task_id.clone().unwrap_or_default(),
                canonical_scenario_id,
                scenario_fingerprint,
                command,
            };
            let ran = self
                .run_validation_with_commands(repo_id, sha.clone(), image, &[], None, &claims.subject, kind, "prove_task_evidence", &meta, Some(commands.clone()), &check_context, Some(evidence), None)
                .await?;
            let verdict = agent_controller_core::evidence::evidence_verdict(if ran.succeeded { 0 } else { 1 }, &ran.logs);
            let tail_start = ran.logs.char_indices().rev().nth(3_999).map_or(0, |(index, _)| index);
            output.checks.push(DeclaredCheckOutput {
                requirement_id: binding.requirement_id,
                scenario_key: binding.scenario_key,
                verification_context,
                check_context,
                commands: commands.into_iter().map(|command| command.command).collect(),
                verdict: verdict.name().to_owned(),
                tests_run: verdict.tests_run(),
                logs_tail: ran.logs[tail_start..].to_owned(),
            });
        }
        Ok(Json(output))
    }

    pub(crate) async fn create_context_pack_impl(&self, params: CreateContextPackParams, parts: http::request::Parts) -> Result<Json<ContextPackOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "create_context_pack", path: None, resource_ref: "" }).await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.run_id)?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != claims.subject {
            return Err(McpError::invalid_request("run is not owned by this subject in this repository", None));
        }
        if run.status.is_terminal() {
            return Err(McpError::invalid_request("cannot create context for a terminal run", None));
        }
        let explicit_scope = params.system_id.is_some() || params.spec_change_id.is_some() || params.workspace_id.is_some();
        let adopted = if explicit_scope { None } else { self.adopted_change_scope(&run).await? };
        let new_pack = if let Some(pack) = self.review_context_pack(&run, &claims).await? {
            if let Some(id) = run.context_pack_id {
                let pack = self.context_packs.get(id).await.map_err(Self::map_agent_run_error)?;
                return Ok(Json(self.context_pack_output(pack).await));
            }
            pack
        } else if let Some((system_id, spec_change_id)) = adopted {
            self.build_multi_context_pack(repo_id, run.id, system_id, spec_change_id, None, run.agent_task_id, &claims, &params.retrieval_results).await?
        } else if explicit_scope {
            if params.workspace_id.is_some() && (params.system_id.is_some() || params.spec_change_id.is_some()) { return Err(McpError::invalid_request("workspace_id is mutually exclusive with system_id/spec_change_id", None)); }
            let (system_id, spec_change_id) = if let Some(workspace_id) = params.workspace_id {
                let scope: Option<(Uuid, Uuid)> = sqlx::query_as("SELECT system_id, spec_change_id FROM agent_workspace WHERE id = $1").bind(workspace_id).fetch_optional(&self.db_pool).await.map_err(|e| McpError::internal_error(format!("failed to resolve workspace scope: {e}"), None))?;
                scope.ok_or_else(|| McpError::invalid_request("workspace was not found", None))?
            } else { match (params.system_id, params.spec_change_id) { (Some(system_id), Some(spec_change_id)) => (system_id, spec_change_id), _ => return Err(McpError::invalid_request("system_id and spec_change_id must be provided together", None)) } };
            if run.system_id != Some(system_id) || run.spec_change_id != Some(spec_change_id) { return Err(McpError::invalid_request("explicit context scope does not match the Agent Run linkage", None)); }
            self.build_multi_context_pack(repo_id, run.id, system_id, spec_change_id, params.workspace_id, None, &claims, &params.retrieval_results).await?
        } else {
            let source_sha = self.resolve_ref(repo_id, &params.r#ref).await?;
            self.build_context_pack(repo_id, run.id, run.system_id, source_sha.as_str(), &params.r#ref, &claims, &params.retrieval_results).await?
        };
        let pack = self.context_packs.create(new_pack).await.map_err(Self::map_agent_run_error)?;
        self.agent_runs.set_context_pack_id(run.id, &claims.subject, pack.id).await.map_err(Self::map_agent_run_error)?;
        Ok(Json(self.context_pack_output(pack).await))
    }

    pub(crate) async fn get_context_pack_impl(&self, params: GetContextPackParams, parts: http::request::Parts) -> Result<Json<ContextPackOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_context_pack", path: None, resource_ref: "" }).await?;
        let pack = self.context_packs.get(params.pack_id).await.map_err(Self::map_agent_run_error)?;
        if pack.repo_id != repo_id {
            return Err(McpError::invalid_request("context pack is not in this repository", None));
        }
        Self::validate_bound_run(claims.agent_scope.agent_run_id, pack.run_id)?;
        let expected_hash = Self::context_manifest_hash(&pack.manifest)?;
        if expected_hash != pack.manifest_hash {
            return Err(McpError::internal_error("context pack manifest hash mismatch", None));
        }
        Self::validate_authoritative_entries(&pack.manifest, repo_id, &pack.source_sha)?;
        self.authorize_review_manifest(&claims, &pack.manifest).await?;
        Ok(Json(self.context_pack_output(pack).await))
    }

    pub(crate) async fn create_checkpoint_impl(&self, params: CreateCheckpointParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "create_checkpoint", path: None, resource_ref: "" }).await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.run_id)?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != claims.subject { return Err(McpError::invalid_request("run is not owned by this subject in this repository", None)); }
        self.validate_agent_run(repo_id, Some(params.run_id), &claims.subject, claims.agent_scope.agent_run_id).await?;
        if run.status.is_terminal() { return Err(McpError::invalid_request("cannot create a checkpoint for a terminal run", None)); }
        if run.agent_task_id != Some(params.task_id) { return Err(McpError::invalid_request("task_id must match the Agent Run task", None)); }
        if params.artifacts.len() > 256 { return Err(McpError::invalid_request("checkpoint has more than 256 artifacts", None)); }
        let checkpoint_id = Uuid::new_v4();
        let mut artifacts = Vec::with_capacity(params.artifacts.len());
        let mut uploaded: Vec<String> = Vec::new();
        let mut paths = HashSet::new();
        let mut total_bytes = 0_usize;
        for item in params.artifacts {
            if !valid_checkpoint_path(&item.path) || !paths.insert(item.path.clone()) { return Err(McpError::invalid_request(format!("invalid or duplicate checkpoint path: {}", item.path), None)); }
            let bytes = if item.is_deleted { Vec::new() } else {
                let encoded = item.content_base64.ok_or_else(|| McpError::invalid_request(format!("artifact {} has no content", item.path), None))?;
                let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|_| McpError::invalid_request(format!("artifact {} has invalid base64", item.path), None))?;
                if bytes.len() > 8 * 1024 * 1024 { return Err(McpError::invalid_request(format!("artifact {} exceeds the size limit", item.path), None)); }
                bytes
            };
            let artifact_size = bytes.len() as u64;
            total_bytes = total_bytes.saturating_add(artifact_size as usize);
            if total_bytes > 64 * 1024 * 1024 { for key in uploaded { let _ = self.blob_store.delete(&key).await; } return Err(McpError::invalid_request("checkpoint exceeds the total size limit of 67108864 bytes", None)); }
            let digest = checkpoint_digest(&bytes);
            let blob_key = format!("agent-checkpoints/{checkpoint_id}/{digest}");
            if !item.is_deleted {
                let body = Box::pin(stream::once(async move { Ok::<Bytes, std::io::Error>(Bytes::from(bytes)) })) as storage::ByteStream;
                if let Err(error) = self.blob_store.put_stream(&blob_key, body).await { for key in uploaded { let _ = self.blob_store.delete(&key).await; } return Err(McpError::internal_error(format!("failed to store checkpoint artifact: {error}"), None)); }
                let meta = match self.blob_store.stat(&blob_key).await { Ok(meta) => meta, Err(error) => { for key in uploaded { let _ = self.blob_store.delete(&key).await; } return Err(McpError::internal_error(format!("failed to verify checkpoint artifact: {error}"), None)); } };
                if meta.size != artifact_size { let _ = self.blob_store.delete(&blob_key).await; for key in uploaded { let _ = self.blob_store.delete(&key).await; } return Err(McpError::invalid_request("checkpoint artifact size changed during upload", None)); }
                uploaded.push(blob_key.clone());
            }
            artifacts.push(CheckpointArtifact { path: item.path, blob_key, sha256: digest, size_bytes: artifact_size as i64, file_mode: item.file_mode, is_deleted: item.is_deleted, required: item.required, content_type: item.content_type });
        }
        for artifact in &mut artifacts { if !artifact.is_deleted { artifact.size_bytes = self.blob_store.stat(&artifact.blob_key).await.map_err(|error| McpError::internal_error(format!("failed to read checkpoint size: {error}"), None))?.size as i64; } }
        let manifest_hash = checkpoint_digest(metadata::canonical_json_bytes(&params.manifest));
        let checkpoint = match self.checkpoints.create(metadata::NewCheckpoint { id: checkpoint_id, run_id: params.run_id, task_id: params.task_id, workspace_id: params.workspace_id, context_pack_id: params.context_pack_id, schema_version: params.schema_version, state: CheckpointState::Published, manifest: params.manifest, manifest_hash, expires_at: chrono::Utc::now() + chrono::Duration::days(30), artifacts }).await { Ok(checkpoint) => checkpoint, Err(error) => { for key in uploaded { let _ = self.blob_store.delete(&key).await; } return Err(Self::map_agent_run_error(error)); } };
        Ok(Json(serde_json::json!({ "id": checkpoint.id, "run_id": checkpoint.run_id, "task_id": checkpoint.task_id, "state": "PUBLISHED", "manifest": checkpoint.manifest, "manifest_hash": checkpoint.manifest_hash, "artifacts": checkpoint.artifacts.iter().map(|artifact| serde_json::json!({"path": artifact.path, "sha256": artifact.sha256, "size_bytes": artifact.size_bytes, "is_deleted": artifact.is_deleted})).collect::<Vec<_>>() })))
    }

    pub(crate) async fn get_checkpoint_impl(&self, params: GetCheckpointParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_checkpoint", path: None, resource_ref: "" }).await?;
        let checkpoint = self.checkpoints.get(params.checkpoint_id).await.map_err(Self::map_agent_run_error)?;
        let run = self.agent_runs.get(checkpoint.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id { return Err(McpError::invalid_request("checkpoint is not in this repository", None)); }
        checkpoint_run_access(&self.db_pool, claims.agent_scope.agent_run_id, checkpoint.run_id).await?;
        if checkpoint.expires_at <= chrono::Utc::now() {
            return Err(McpError::invalid_request("checkpoint retention period has expired", None));
        }
        if checkpoint_digest(metadata::canonical_json_bytes(&checkpoint.manifest)) != checkpoint.manifest_hash {
            return Err(McpError::internal_error("checkpoint manifest hash mismatch", None));
        }
        self.checkpoint_output(checkpoint).await.map(Json)
    }

    /// The published form of a checkpoint with every artifact read back and verified against its digest.
    /// The checkpoint's output, once its manifest is checked against the hash the platform stored (REQ-ACI-014).
    pub(crate) async fn verified_checkpoint_output(&self, checkpoint: metadata::Checkpoint) -> Result<serde_json::Value, McpError> {
        if checkpoint_digest(metadata::canonical_json_bytes(&checkpoint.manifest)) != checkpoint.manifest_hash {
            return Err(McpError::internal_error("checkpoint manifest hash mismatch", None));
        }
        self.checkpoint_output(checkpoint).await
    }

    /// REQ-ACI-027 (task 3.2): the last unexpired checkpoint of the nearest ancestor that has one, walking up only through
    /// runs that ended with `provider_unavailable`. `None` when the parent did not end that way, or when no ancestor on
    /// that way has a checkpoint; the caller then takes the best by rung as before.
    pub(crate) async fn continuation_checkpoint(&self, parent: Option<Uuid>) -> Result<Option<metadata::Checkpoint>, McpError> {
        let mut current = parent;
        while let Some(run_id) = current {
            let for_provider: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_run_failure WHERE run_id = $1 AND class = 'provider_unavailable')")
                .bind(run_id).fetch_one(&self.db_pool).await
                .map_err(|error| McpError::internal_error(format!("failed to read the failure of the run: {error}"), None))?;
            if !for_provider { return Ok(None); }
            let latest = self.checkpoints.list_for_run(run_id).await.map_err(Self::map_agent_run_error)?
                .into_iter()
                .filter(|checkpoint| checkpoint.expires_at > chrono::Utc::now())
                .max_by_key(|checkpoint| checkpoint.created_at);
            if latest.is_some() { return Ok(latest); }
            current = sqlx::query_scalar::<_, Option<Uuid>>("SELECT parent_run_id FROM agent_run WHERE id = $1")
                .bind(run_id).fetch_one(&self.db_pool).await
                .map_err(|error| McpError::internal_error(format!("failed to read the parent of the run: {error}"), None))?;
        }
        Ok(None)
    }

    pub(crate) async fn checkpoint_output(&self, checkpoint: metadata::Checkpoint) -> Result<serde_json::Value, McpError> {
        let mut output = Vec::new();
        for artifact in checkpoint.artifacts {
            let content = if artifact.is_deleted { None } else {
                let bytes = storage::read_verified(&*self.blob_store, &artifact.blob_key, &artifact.sha256, artifact.size_bytes as u64, 8 * 1024 * 1024)
                    .await
                    .map_err(|error| McpError::internal_error(format!("checkpoint artifact {} failed integrity check: {error}", artifact.path), None))?;
                Some(base64::engine::general_purpose::STANDARD.encode(bytes))
            };
            output.push(serde_json::json!({"path": artifact.path, "sha256": artifact.sha256, "size_bytes": artifact.size_bytes, "is_deleted": artifact.is_deleted, "content_base64": content}));
        }
        Ok(serde_json::json!({"id": checkpoint.id, "run_id": checkpoint.run_id, "task_id": checkpoint.task_id, "state": "PUBLISHED", "manifest": checkpoint.manifest, "manifest_hash": checkpoint.manifest_hash, "artifacts": output}))
    }

    pub(crate) async fn get_best_checkpoint_impl(&self, params: GetAgentRunParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_best_checkpoint", path: None, resource_ref: "" }).await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.run_id)?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id { return Err(McpError::invalid_request("run is not in this repository", None)); }
        // A checkpoint-resumed run already has its parent's checkpoint applied
        // to the workspace by the platform. Return exactly that checkpoint and
        // tell the worker not to re-apply its artifacts, so the process stages
        // resume instead of restarting on an already-modified tree.
        if run.harness == "continuation"
            && let Some(checkpoint_id) = sqlx::query_scalar::<_, Uuid>(
                "SELECT (manifest->>'checkpoint_id')::uuid FROM context_pack WHERE run_id = $1",
            )
            .bind(run.id)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read the continuation checkpoint: {error}"), None))?
            && let Ok(checkpoint) = self.checkpoints.get(checkpoint_id).await
        {
            let rank = checkpoint.manifest["verification"]["rank"].as_u64().unwrap_or(0);
            return Ok(Json(serde_json::json!({
                "checkpoint": self.verified_checkpoint_output(checkpoint).await?,
                "rank": rank,
                "continuation": true,
                "workspace_restored": true,
            })));
        }
        // REQ-ACI-027 (task 3.2): the parent ended for its model provider's limit, so the attempt continues from the
        // parent's last checkpoint whatever its rung was. The rung it had is the rung of that checkpoint.
        if let Some(checkpoint) = self.continuation_checkpoint(run.parent_run_id).await? {
            let rank = checkpoint.manifest["verification"]["rank"].as_u64().unwrap_or(0);
            return Ok(Json(serde_json::json!({"checkpoint": self.verified_checkpoint_output(checkpoint).await?, "rank": rank, "continuation": true})));
        }
        let ancestors: Vec<Uuid> = sqlx::query_scalar(
            "WITH RECURSIVE lineage AS (
                 SELECT id, parent_run_id FROM agent_run WHERE id = $1
                 UNION ALL
                 SELECT parent.id, parent.parent_run_id FROM agent_run parent JOIN lineage child ON child.parent_run_id = parent.id
             ) SELECT id FROM lineage WHERE id <> $1",
        ).bind(params.run_id).fetch_all(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to read the chain of the run: {error}"), None))?;
        let mut best: Option<(u64, metadata::Checkpoint)> = None;
        for ancestor in ancestors {
            for checkpoint in self.checkpoints.list_for_run(ancestor).await.map_err(Self::map_agent_run_error)? {
                if checkpoint.expires_at <= chrono::Utc::now() { continue; }
                let rank = checkpoint.manifest["verification"]["rank"].as_u64().unwrap_or(0);
                if best.as_ref().is_none_or(|(held, current)| (rank, checkpoint.created_at) > (*held, current.created_at)) {
                    best = Some((rank, checkpoint));
                }
            }
        }
        let Some((rank, checkpoint)) = best.filter(|(rank, _)| *rank > 0) else {
            return Ok(Json(serde_json::json!({"checkpoint": null, "rank": 0, "continuation": false})));
        };
        Ok(Json(serde_json::json!({"checkpoint": self.verified_checkpoint_output(checkpoint).await?, "rank": rank, "continuation": false})))
    }

    pub(crate) async fn list_checkpoints_impl(&self, params: ListCheckpointsParams, parts: http::request::Parts) -> Result<Json<ListCheckpointsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_checkpoints", path: None, resource_ref: "" }).await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.run_id)?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id { return Err(McpError::invalid_request("run is not in this repository", None)); }
        let checkpoints = self.checkpoints.list_for_run(params.run_id).await.map_err(Self::map_agent_run_error)?;
        Ok(Json(ListCheckpointsOutput { checkpoints: checkpoints.into_iter().map(|checkpoint| serde_json::json!({"id": checkpoint.id, "run_id": checkpoint.run_id, "task_id": checkpoint.task_id, "state": "PUBLISHED", "manifest_hash": checkpoint.manifest_hash, "created_at": checkpoint.created_at})).collect() }))
    }

    pub(crate) async fn create_agent_run_impl(&self, params: CreateAgentRunParams, parts: http::request::Parts) -> Result<Json<AgentRunOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "create_agent_run", path: None, resource_ref: "" }).await?;
        if params.harness.trim().is_empty() {
            return Err(McpError::invalid_request("harness must not be empty", None));
        }
        if params.profile_id.is_some() != params.profile_version.is_some() {
            return Err(McpError::invalid_request("profile_id and profile_version must be provided together", None));
        }
        let profile_allowed_tools = if let (Some(profile_id), Some(profile_version)) = (&params.profile_id, params.profile_version) {
            if profile_id.trim().is_empty() || profile_version <= 0 {
                return Err(McpError::invalid_request("profile_id must not be empty and profile_version must be positive", None));
            }
            match profile_allowed_tools_for_run(&self.db_pool, repo_id, profile_id, profile_version)
                .await
                .map_err(|error| McpError::internal_error(format!("failed to load Agent Run profile grant: {error}"), None))?
            {
                Some(tools) => Some(tools),
                None => return Err(McpError::invalid_request("profile does not exist at the requested version in the repository organization", None)),
            }
        } else {
            None
        };
        let agent_identity_id = verified_managed_identity_for_run(
            &self.db_pool, &parts.headers, repo_id, params.profile_id.as_deref(), params.profile_version,
        ).await.map_err(|error| match error {
            ManagedIdentityError::Unauthorized => McpError::invalid_request("registered agent identity requires a valid controller credential", None),
            ManagedIdentityError::Internal(error) => McpError::internal_error(error, None),
        })?;
        self.validate_artifact_trace(repo_id, params.repository_change_id, params.agent_task_id).await?;
        if let Some(task_id) = params.agent_task_id {
            // REQ-SDEL-005: the hold is checked on the MCP path too -- the
            // REST path has always refused held tasks and held repository
            // changes; this path used to accept them, which is exactly the
            // one-path check the requirement's own trap names.
            metadata::agent_task::ensure_execution_released(&self.db_pool, task_id)
                .await
                .map_err(|error| match error {
                    common::Error::Conflict(reason) => McpError::invalid_request(reason, None),
                    other => McpError::internal_error(other.to_string(), None),
                })?;
            let pslc: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pslc_workflow_attempt WHERE id = $1)")
                .bind(task_id)
                .fetch_one(&self.db_pool)
                .await
                .map_err(|error| McpError::internal_error(error.to_string(), None))?;
            if pslc {
                return Err(McpError::invalid_request("PSLC runs are created by the managed controller", None));
            }
        }
        if let Some(reference) = params.reference_merge_request_id {
            crate::context_reference::check_reference_merge_request(&self.db_pool, params.repo_id, reference).await
                .map_err(|reason| McpError::invalid_request(reason, None))?;
        }
        if let Some(parent_id) = params.parent_run_id {
            let parent = self.agent_runs.get(parent_id).await.map_err(Self::map_agent_run_error)?;
            if parent.repo_id != repo_id || parent.subject != claims.subject {
                return Err(McpError::invalid_request("parent_run_id is not owned by this subject in this repository", None));
            }
        }
        // PT-6: establish the minimum risk before minting the child grant.
        // The inputs below come from platform state, not an LLM or a caller
        // supplied score. File-level facts are added when a concrete commit
        // is evaluated; run creation already knows the System scope and the
        // target repository's effective branch protection.
        let repository_count = if let Some(system_id) = params.system_id {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM system_repository WHERE system_id = $1")
                .bind(system_id)
                .fetch_one(&self.db_pool)
                .await
                .map_err(|error| McpError::internal_error(format!("failed to inspect Agent Run repository scope: {error}"), None))?
                .max(1) as u32
        } else {
            1
        };
        let default_branch = self.git_backend.resolve_head(repo_id).await
            .map_err(|error| McpError::internal_error(format!("failed to inspect target branch for risk policy: {error}"), None))?;
        let effective_rules = self
            .branch_protection
            .list_effective_rules(repo_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to inspect branch policy for risk evaluation: {error}"), None))?;
        let target_ref = default_branch.as_deref().map(|branch| format!("refs/heads/{branch}"));
        let matched_rule = target_ref.as_deref().and_then(|ref_name| metadata::matching_rule(&effective_rules, ref_name));
        let risk_facts = RiskFacts {
            repository_count,
            // Not a fact about the run: whether an action writes a protected ref is
            // known only when the action is evaluated (`enforce_run_policy_for_ref`).
            protected_branch: false,
            required_check_count: matched_rule.map(|rule| rule.required_check_contexts.len() as u32).unwrap_or(0),
            required_check_contexts: matched_rule.map(|rule| rule.required_check_contexts.clone()).unwrap_or_default(),
            ..RiskFacts::default()
        };
        let risk_decision = self.apply_agent_run_path_policy(metadata::evaluate_risk(&risk_facts), repo_id).await;
        let task_tags = match params.agent_task_id {
            Some(task_id) => self.agent_tasks.get(task_id).await
                .map_err(|error| McpError::internal_error(format!("failed to load Agent Run task scope: {error}"), None))?
                .skill_tags,
            None => Vec::new(),
        };
        if task_tags.iter().any(|tag| tag == "ai-review-fix") {
            return Err(McpError::invalid_request("review fix runs are admitted by managed dispatch", None));
        }
        let process_tools = match params.agent_task_id {
            Some(task_id) => pinned_process_tools_for_task(&self.db_pool, task_id).await
                .map_err(|error| McpError::internal_error(format!("failed to read the chain's process for the run scope: {error}"), None))?,
            None => None,
        };
        let grant_scope = run_scope_for_chain(
            repo_id,
            &claims.agent_scope,
            &task_tags,
            profile_allowed_tools.as_deref(),
            process_tools.as_deref(),
        );
        if grant_scope.repo_ids.as_ref().is_some_and(Vec::is_empty)
            || grant_scope.tool_allowlist.as_ref().is_some_and(Vec::is_empty)
        {
            return Err(McpError::invalid_request("the profile, task, and caller scopes have no permitted tools or repository in common", None));
        }
        let run_id = Uuid::new_v4();
        let new_run = metadata::NewAgentRun {
            id: run_id, repo_id, system_id: params.system_id,
            spec_change_id: params.spec_change_id, agent_task_id: params.agent_task_id,
            repository_change_id: params.repository_change_id, parent_run_id: params.parent_run_id,
            subject: claims.subject.clone(), token_kind: match kind { auth::pat::TokenKind::Human => "human", auth::pat::TokenKind::Agent => "agent" }.to_string(), harness: params.harness.clone(),
            provider: params.provider, model_id: params.model_id,
            profile_id: params.profile_id, profile_version: params.profile_version,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        let run = match self.agent_runs.create(new_run).await {
            Ok(run) => run,
            Err(error) => return Err(Self::map_agent_run_error(error)),
        };
        // REQ-SDEL-005: the pre-admission hold check and this INSERT are two
        // statements; a hold installed in between is closed here by failing
        // the just-created run before any grant exists.
        if let Some(task_id) = run.agent_task_id
            && let Err(error) = metadata::agent_task::ensure_execution_released(&self.db_pool, task_id).await
        {
            let reason = match error {
                common::Error::Conflict(reason) => reason,
                other => other.to_string(),
            };
            let _ = self.agent_runs.transition(run.id, &claims.subject, AgentRunStatus::Failed, Some("execution release installed between admission and creation"), Some("execution_hold_race"), &metadata::AgentRunUsageReport::default()).await;
            return Err(McpError::invalid_request(reason, None));
        }
        if let Some(reference) = params.reference_merge_request_id {
            crate::context_reference::pin_reference_merge_request(&self.db_pool, run.id, reference).await
                .map_err(|reason| McpError::internal_error(reason, None))?;
        }
        if let Some(identity_id) = agent_identity_id {
            sqlx::query("UPDATE agent_run SET agent_identity_id = $1 WHERE id = $2")
                .bind(identity_id)
                .bind(run.id)
                .execute(&self.db_pool)
                .await
                .map_err(|error| {
                    McpError::internal_error(
                        format!("failed to persist managed agent identity: {error}"),
                        None,
                    )
                })?;
        }
        let grant = match auth::pat::create_agent_scoped_for_run(
            &self.db_pool,
            &claims.subject,
            &format!("agent-run-{}", params.harness),
            Some(chrono::Utc::now() + chrono::Duration::seconds(self.agent_run_grant_ttl_seconds)),
            grant_scope,
            run.id,
        ).await {
            Ok(grant) => grant,
            Err(error) => {
                let _ = self.agent_runs.transition(run.id, &claims.subject, AgentRunStatus::Failed, Some("failed to mint the run-scoped grant"), Some("grant_creation_failed"), &metadata::AgentRunUsageReport::default()).await;
                return Err(McpError::internal_error(format!("failed to mint agent run grant: {error}"), None));
            }
        };
        let policy_decision_id = Uuid::new_v4();
        let facts_json = serde_json::to_value(&risk_facts)
            .map_err(|error| McpError::internal_error(format!("failed to serialize risk facts: {error}"), None))?;
        let mut decision_json = serde_json::to_value(&risk_decision)
            .map_err(|error| McpError::internal_error(format!("failed to serialize risk decision: {error}"), None))?;
        // S4 REQ-AAU-001: pin the mode the run started under. A later
        // Strict->Standard change must not expand this run's powers.
        if let Ok(policy) = metadata::agent_autonomy_policy::resolve_for(
            &self.db_pool, run.repo_id, &task_tags, metadata::AutonomyMode::StrictControl, false,
        ).await {
            decision_json["autonomy_mode"] = serde_json::json!(policy.mode.as_str());
        }
        if let Err(error) = sqlx::query(
            "INSERT INTO agent_run_policy_decision (id, agent_run_id, policy_version, risk_class, facts, decision) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(policy_decision_id)
        .bind(run.id)
        .bind(&risk_decision.policy_version)
        .bind(risk_decision.risk_class.as_str())
        .bind(facts_json)
        .bind(decision_json)
        .execute(&self.db_pool)
        .await
        {
            let _ = auth::pat::revoke(&self.db_pool, grant.id, &claims.subject).await;
            return Err(McpError::internal_error(format!("failed to persist Agent Run risk policy decision: {error}"), None));
        }
        let run = match self.agent_runs.set_grant_id(run.id, &claims.subject, grant.id).await {
            Ok(run) => run,
            Err(error) => {
                let _ = auth::pat::revoke(&self.db_pool, grant.id, &claims.subject).await;
                return Err(Self::map_agent_run_error(error));
            }
        };
        let mut output = self.agent_run_output(run).await?;
        output.agent_identity_id = agent_identity_id;
        output.grant_token = Some(grant.token);
        Ok(Json(output))
    }

    pub(crate) async fn list_agent_runs_impl(&self, params: ListAgentRunsParams, parts: http::request::Parts) -> Result<Json<ListAgentRunsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_agent_runs", path: None, resource_ref: "" }).await?;
        let limit = params.limit.unwrap_or(50).clamp(1, 200);
        let runs = self.agent_runs.list_for_repo(repo_id, limit).await.map_err(Self::map_agent_run_error)?;
        let runs = if let Some(bound_run_id) = claims.agent_scope.agent_run_id {
            runs.into_iter().filter(|run| run.id == bound_run_id).collect()
        } else {
            runs
        };
        let mut outputs = Vec::with_capacity(runs.len());
        for run in runs {
            outputs.push(self.agent_run_output(run).await?);
        }
        Ok(Json(ListAgentRunsOutput { runs: outputs }))
    }

    pub(crate) async fn get_agent_run_impl(&self, params: GetAgentRunParams, parts: http::request::Parts) -> Result<Json<AgentRunOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_agent_run", path: None, resource_ref: "" }).await?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("agent run is not in this repository", None));
        }
        Self::validate_bound_run(claims.agent_scope.agent_run_id, run.id)?;
        let diagnostics = task_history::read_run_diagnostics(
            self.agent_tasks.as_ref(),
            run.agent_task_id,
            run.id,
            run.harness == "managed",
        )
        .await
        .map_err(Self::map_task_error)?;
        let mut output = self.agent_run_output(run).await?;
        output.diagnostics = Some(diagnostics);
        if let Some(ledger) = &self.model_ledger {
            output.usage_receipts = Some(ledger.usage_events_for_run(params.run_id).await
                .map_err(|error| McpError::internal_error(format!("failed to read Agent Run usage receipts: {error}"), None))?
                .into_iter()
                .map(|event| AgentRunUsageReceiptOutput {
                    id: event.id,
                    deployment_catalog_entity_id: event.deployment_catalog_entity_id,
                    request_key: event.request_key,
                    origin: event.origin,
                    input_tokens: event.input_tokens,
                    output_tokens: event.output_tokens,
                    request_state: event.request_state,
                    request_outcome: event.request_outcome,
                    is_unknown: event.is_unknown,
                    provider_usage: event.provider_usage,
                    server_recorded_at: event.server_recorded_at,
                })
                .collect());
        }
        Ok(Json(output))
    }

    pub(crate) async fn get_task_history_impl(&self, params: GetTaskHistoryParams, parts: http::request::Parts) -> Result<Json<task_history::TaskHistoryPage>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_task_history", path: None, resource_ref: "" }).await?;
        let task = self.agent_tasks.get(params.task_id).await.map_err(Self::map_task_error)?;
        if task.repo_id != repo_id {
            return Err(McpError::invalid_request("task is not in this repository", None));
        }
        let page = task_history::read_page(&self.db_pool, self.agent_tasks.as_ref(), repo_id.as_uuid(), params.task_id, params.after_seq, params.limit).await.map_err(Self::map_task_error)?;
        Ok(Json(page))
    }

    /// managed-agent-operability 2.2 (REQ-MAR-001): the task's whole current diagnostic picture,
    /// through the same projection the REST route serves.
    pub(crate) async fn get_task_diagnostics_impl(&self, params: GetTaskDiagnosticsParams, parts: http::request::Parts) -> Result<Json<task_history::TaskDiagnostics>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_task_diagnostics", path: None, resource_ref: "" }).await?;
        let task = self.agent_tasks.get(params.task_id).await.map_err(Self::map_task_error)?;
        if task.repo_id != repo_id {
            return Err(McpError::invalid_request("task is not in this repository", None));
        }
        let diagnostics = task_history::read_task_diagnostics(&self.db_pool, self.agent_tasks.as_ref(), repo_id.as_uuid(), params.task_id).await.map_err(Self::map_task_error)?;
        Ok(Json(diagnostics))
    }

    pub(crate) async fn get_agent_run_journal_impl(&self, params: GetAgentRunJournalParams, parts: http::request::Parts) -> Result<Json<journal_read::JournalPage>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        // The same checks as reading the run itself (`get_agent_run` above): read access to the repository, the run in that repository,
        // and a grant bound to one run reads only that run.
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_agent_run_journal", path: None, resource_ref: "" }).await?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("agent run is not in this repository", None));
        }
        Self::validate_bound_run(claims.agent_scope.agent_run_id, run.id)?;
        let page = journal_read::read_page(&self.agent_runs, &self.blob_store, &run, params.after_seq, params.limit)
            .await
            .map_err(Self::map_agent_run_error)?;
        Ok(Json(page))
    }

    pub(crate) async fn transition_agent_run_impl(&self, params: TransitionAgentRunParams, parts: http::request::Parts) -> Result<Json<AgentRunOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "transition_agent_run", path: None, resource_ref: &params.status }).await?;
        let current = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if current.repo_id != repo_id || current.subject != claims.subject {
            return Err(McpError::invalid_request("agent run is not owned by this subject in this repository", None));
        }
        Self::validate_bound_run(claims.agent_scope.agent_run_id, current.id)?;
        let next = AgentRunStatus::parse(&params.status).map_err(Self::map_agent_run_error)?;
        // Refused before the run is touched: a bad report must not end the run without its reason.
        if let Some(failure) = &params.failure {
            if next != AgentRunStatus::Failed {
                return Err(McpError::invalid_request("a failure can only be reported with status failed", None));
            }
            metadata::validate_failure(&failure.class, &failure.data).map_err(Self::map_agent_run_error)?;
        }
        // REQ-ACI-017: a run stops its chain for decomposition only on a verified plan too long for
        // one attempt, never on a bare word: the outcome blocks the task, so it must carry the class
        // that justifies it. Two `plan_invalid` in a row are the platform's call when it reserves the
        // next attempt (it knows whether escalation remains), not the run's.
        let stops_for_decomposition = params.outcome.as_deref() == Some(NEEDS_DECOMPOSITION);
        // ACI28: a chain stops for clarification only when a person must answer: declared evidence that
        // proves nothing, or a task whose proof is not a test.
        let stops_for_clarification = params.outcome.as_deref() == Some(NEEDS_CLARIFICATION);
        if stops_for_clarification
            && (next != AgentRunStatus::Failed || !params.failure.as_ref().is_some_and(|failure| matches!(failure.class.as_str(), "evidence_invalid" | "unclear_task")))
        {
            return Err(McpError::invalid_request("outcome needs_clarification requires status failed and a failure of class evidence_invalid or unclear_task", None));
        }
        if stops_for_decomposition
            && (next != AgentRunStatus::Failed || !params.failure.as_ref().is_some_and(|failure| failure.class == "task_too_large"))
        {
            return Err(McpError::invalid_request("outcome needs_decomposition requires status failed and a failure of class task_too_large", None));
        }
        let mut usage = metadata::AgentRunUsageReport {
            input_tokens: params.input_tokens,
            output_tokens: params.output_tokens,
            reported_cost_micros: params.reported_cost_micros,
            usage_source: params.usage_source.clone(),
        };
        if next.is_terminal() && usage.input_tokens.is_none() && usage.output_tokens.is_none() {
            usage = self.usage_report_from_receipts(params.run_id).await;
        }
        let run = self.agent_runs.transition(params.run_id, &claims.subject, next, params.summary.as_deref(), params.outcome.as_deref(), &usage).await.map_err(Self::map_agent_run_error)?;
        if run.status.is_terminal() {
            match &self.model_ledger {
                Some(ledger) => {
                    if let Err(error) = ledger.mark_unreported_model_requests_unknown(run.id).await {
                        tracing::warn!(%error, run_id = %run.id, "terminal run retained unresolved model request reservations conservatively");
                    }
                }
                None => tracing::error!(run_id = %run.id, "no model ledger is configured, so the unreported model requests of an ended run stay reserved"),
            }
        }
        if let Some(failure) = &params.failure {
            self.agent_runs.record_failure(run.id, &claims.subject, &failure.class, &failure.data).await.map_err(Self::map_agent_run_error)?;
        }
        // The stopped task leaves dispatch until a person reopens or cancels it; the run's summary
        // carries the request to split it (ACI27).
        if stops_for_decomposition
            && let Some(task_id) = run.agent_task_id
        {
            // The run is already terminal, so a task that cannot be blocked (a person cancelled it
            // meanwhile) is logged, not turned into a failed call the worker cannot repeat.
            match self.agent_tasks.get(task_id).await {
                Ok(before) if before.status == AgentTaskStatus::InProgress => match self.agent_tasks.block_for_decomposition(task_id).await {
                    Ok(blocked) => self.publish_task_status_changed(&blocked, before.status.as_str()).await,
                    Err(error) => tracing::warn!(%error, run_id = %run.id, %task_id, "a chain stopped for decomposition but its task could not be blocked"),
                },
                Ok(before) => tracing::warn!(run_id = %run.id, %task_id, status = before.status.as_str(), "a chain stopped for decomposition on a task that is not in progress"),
                Err(error) => tracing::warn!(%error, run_id = %run.id, %task_id, "a chain stopped for decomposition but its task could not be read"),
            }
        }
        if stops_for_clarification
            && let Some(task_id) = run.agent_task_id
        {
            match self.agent_tasks.get(task_id).await {
                Ok(before) if before.status == AgentTaskStatus::InProgress => match self.agent_tasks.block_for_clarification(task_id).await {
                    Ok(blocked) => self.publish_task_status_changed(&blocked, before.status.as_str()).await,
                    Err(error) => tracing::warn!(%error, run_id = %run.id, %task_id, "a chain stopped for clarification but its task could not be blocked"),
                },
                Ok(before) => tracing::warn!(run_id = %run.id, %task_id, status = before.status.as_str(), "a chain stopped for clarification on a task that is not in progress"),
                Err(error) => tracing::warn!(%error, run_id = %run.id, %task_id, "a chain stopped for clarification but its task could not be read"),
            }
        }
        if next.is_terminal()
            && let Some(grant_id) = run.grant_id
        {
            match auth::pat::revoke(&self.db_pool, grant_id, &claims.subject).await {
                Ok(()) => self.record_provenance(
                    repo_id,
                    &claims.subject,
                    kind,
                    "revoke_agent_run_grant",
                    &grant_id.to_string(),
                    None,
                    &ProvenanceMeta { agent_run_id: Some(run.id), ..Default::default() },
                ).await,
                Err(error) => tracing::warn!(%error, %grant_id, "agent run finished but its child grant could not be revoked"),
            }
        }
        // A proposal run that ends without a proposal says so in the conversation it wrote for: a person
        // who saw "the agent started" must not be left with silence (`agent-authored-proposal`).
        // A temporary provider failure leaves the task and its claim for the existing managed retry chain.
        let waits_for_provider = next == AgentRunStatus::Failed
            && params.outcome.as_deref() == Some("failed")
            && params.failure.as_ref().is_some_and(|failure| failure.class == "provider_unavailable");
        if matches!(next, AgentRunStatus::Failed | AgentRunStatus::TimedOut)
            && !waits_for_provider
            && let Some(task_id) = run.agent_task_id
        {
            match sqlx::query_scalar::<_, Uuid>("SELECT session_id FROM conversation_proposal_request WHERE agent_task_id = $1").bind(task_id).fetch_optional(&self.db_pool).await {
                Ok(Some(session_id)) => {
                    // This proposal attempt has ended permanently. Close its queue item so the
                    // conversation can accept a new request instead of treating the failed run as active.
                    match self.agent_tasks.get(task_id).await {
                        Ok(task) if task.repo_id == repo_id && matches!(task.status, AgentTaskStatus::Open | AgentTaskStatus::InProgress) => {
                            match self.agent_tasks.cancel(task_id).await {
                                Ok(cancelled) => self.publish_task_status_changed(&cancelled, task.status.as_str()).await,
                                Err(error) => tracing::warn!(%error, %task_id, run_id = %run.id, "failed proposal left its conversation task open"),
                            }
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(%error, %task_id, run_id = %run.id, "failed proposal task could not be read"),
                    }
                    let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
                    let payload = serde_json::json!({ "action": "proposal_failed", "agent_run_id": run.id.to_string(), "task_id": task_id.to_string(), "outcome": params.outcome, "summary": params.summary });
                    if let Err(error) = conversations
                        .append_event(metadata::NewConversationEvent { session_id, client_event_id: format!("propose:{}:failed", run.id), kind: "provenance".to_string(), actor_subject: claims.subject.clone(), payload })
                        .await
                    {
                        tracing::warn!(%error, run_id = %run.id, "a proposal run failed but the conversation could not be told");
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(%error, run_id = %run.id, "a proposal run failed but its conversation could not be looked up"),
            }
        }
        Ok(Json(self.agent_run_output(run).await?))
    }

    pub(crate) async fn record_agent_run_usage_impl(&self, params: RecordAgentRunUsageParams, parts: http::request::Parts) -> Result<Json<RecordAgentRunUsageOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall {
            repo_id, action: Action::Write, tool: "record_agent_run_usage", path: None,
            resource_ref: &params.request_key,
        }).await?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != claims.subject {
            return Err(McpError::invalid_request("agent run is not owned by this subject in this repository", None));
        }
        if !matches!(run.status, metadata::AgentRunStatus::Created | metadata::AgentRunStatus::Running) {
            return Err(McpError::invalid_request("model receipt requires an active Agent Run", None));
        }
        Self::validate_bound_run(claims.agent_scope.agent_run_id, run.id)?;
        if claims.agent_scope.agent_run_id != Some(run.id) {
            return Err(McpError::invalid_request("model receipt requires the active run's grant", None));
        }
        let deployment_catalog_entity_id = params.deployment_catalog_entity_id.or(run.deployment_catalog_entity_id).ok_or_else(||
            McpError::invalid_request("agent run has no managed model deployment", None))?;
        let ledger = self.model_ledger.as_ref().ok_or_else(|| McpError::internal_error("the model ledger is not configured on this gateway", None))?;
        let (event, created) = ledger.record_deployment_usage(model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id, repo_id, agent_run_id: run.id, subject: claims.subject,
            request_key: params.request_key, origin: params.origin,
            input_tokens: params.input_tokens, output_tokens: params.output_tokens,
            provider_usage: params.provider_usage,
            request_outcome: params.request_outcome,
        }).await.map_err(Self::map_agent_run_error)?;
        Ok(Json(RecordAgentRunUsageOutput {
            id: event.id, deployment_catalog_entity_id: event.deployment_catalog_entity_id,
            repo_id: event.repo_id.as_uuid(), agent_run_id: event.agent_run_id,
            request_key: event.request_key, origin: event.origin, input_tokens: event.input_tokens,
            output_tokens: event.output_tokens, is_unknown: event.is_unknown,
            provider_usage: event.provider_usage,
            request_outcome: event.request_outcome, server_recorded_at: event.server_recorded_at, created,
        }))
    }

    pub(crate) async fn approve_agent_run_policy_impl(&self, params: ApproveAgentRunPolicyParams, parts: http::request::Parts) -> Result<Json<AgentRunPolicyApprovalOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if kind != auth::pat::TokenKind::Human {
            return Err(McpError::invalid_request("only a human credential may approve an Agent Run policy gate", None));
        }
        let repo_id = RepoId::new(params.repo_id);
        // `agent-call-observability` REQ-AOBS-001: deliberately NOT
        // wrapped in `authorize_and_record` -- this tool already records
        // its own `agent_provenance` row (same action name) once the
        // approval is actually persisted, further down this function.
        // Logging the bare authorization success here too would leave two
        // rows for one call under the same action name.
        self.authorize_tool(&claims, repo_id, Action::Write, "approve_agent_run_policy", None).await?;
        let run = self.agent_runs.get(params.run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("agent run is not in this repository", None));
        }
        if run.status.is_terminal() {
            return Err(McpError::invalid_request("cannot approve a terminal Agent Run", None));
        }
        let evaluation: Option<(Uuid, String, String, String, String)> = sqlx::query_as(
            "SELECT id, action, verdict, risk_class, facts_hash
             FROM agent_run_policy_evaluation
             WHERE id = $1 AND agent_run_id = $2",
        )
        .bind(params.policy_evaluation_id)
        .bind(params.run_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to load policy evaluation: {error}"), None))?;
        let Some((evaluation_id, action, verdict, risk_class, facts_hash)) = evaluation else {
            return Err(McpError::invalid_request("policy evaluation is not attached to this Agent Run", None));
        };
        if !matches!(verdict.as_str(), "human_gate" | "escalate") {
            return Err(McpError::invalid_request("only a human_gate or escalate evaluation can be approved", None));
        }
        if facts_hash.is_empty() {
            return Err(McpError::invalid_request("policy evaluation predates approval hashing and cannot be approved safely", None));
        }
        sqlx::query(
            "INSERT INTO agent_run_policy_approval
                 (agent_run_id, policy_evaluation_id, action, risk_class, facts_hash, approved_by, approver_kind, reason)
             VALUES ($1, $2, $3, $4, $5, $6, 'human', $7)
             ON CONFLICT (agent_run_id, policy_evaluation_id) DO NOTHING",
        )
        .bind(params.run_id)
        .bind(evaluation_id)
        .bind(&action)
        .bind(&risk_class)
        .bind(&facts_hash)
        .bind(&claims.subject)
        .bind(&params.reason)
        .execute(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to persist policy approval: {error}"), None))?;
        let approved: (Uuid, String, String, String, String, Option<String>, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
            "SELECT id, action, risk_class, approved_by, approver_kind, reason, created_at
             FROM agent_run_policy_approval
             WHERE agent_run_id = $1 AND policy_evaluation_id = $2",
        )
        .bind(params.run_id)
        .bind(evaluation_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read persisted policy approval: {error}"), None))?;
        self.record_provenance(
            repo_id,
            &claims.subject,
            kind,
            "approve_agent_run_policy",
            &evaluation_id.to_string(),
            None,
            &ProvenanceMeta { agent_run_id: Some(params.run_id), ..Default::default() },
        ).await;
        Ok(Json(AgentRunPolicyApprovalOutput {
            approval_id: approved.0,
            repo_id: params.repo_id,
            run_id: params.run_id,
            policy_evaluation_id: evaluation_id,
            action: approved.1,
            risk_class: approved.2,
            approved_by: approved.3,
            approver_kind: approved.4,
            reason: approved.5,
            created_at: approved.6,
        }))
    }

    pub(crate) async fn list_agent_activity_impl(&self, params: ListAgentActivityParams, parts: http::request::Parts) -> Result<Json<ListAgentActivityOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        // `agent-call-observability` REQ-AOBS-001: deliberately NOT
        // instrumented, unlike its siblings -- this tool reads the very
        // log this feature writes to. Logging a call to it would insert a
        // new row for "looked at the log" on every read, inflating the
        // log with self-referential noise and making its own result
        // count grow across repeated calls within one session.
        self.authorize_tool(&claims, repo_id, Action::Read, "list_agent_activity", None).await?;

        let limit = params.limit.unwrap_or(AGENT_ACTIVITY_DEFAULT_LIMIT).clamp(1, AGENT_ACTIVITY_MAX_LIMIT);
        let entries: Vec<AgentActivityEntry> = sqlx::query_as(
            "SELECT p.subject, p.token_kind, p.action, p.resource_ref, p.created_at, p.outcome, \
                    d.title AS decision_title, d.body AS decision_body, \
                    d.commit_sha AS decision_commit_sha, d.mr_id AS decision_mr_id, \
                    p.model_id, p.session_id, p.agent_run_id, p.repository_change_id, p.agent_task_id, p.commit_sha, p.merge_request_id \
             FROM agent_provenance p \
             LEFT JOIN decision_record d \
               ON p.action = 'record_decision' AND d.id::text = p.resource_ref \
             WHERE p.repo_id = $1 ORDER BY p.created_at DESC LIMIT $2",
        )
        .bind(repo_id.as_uuid())
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| McpError::internal_error(format!("failed to list agent activity: {e}"), None))?;

        Ok(Json(ListAgentActivityOutput { entries }))
    }
}
