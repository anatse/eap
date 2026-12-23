//! The bodies of the tools about the explore context and results, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn get_explore_context_impl(&self, params: GetExploreContextParams, parts: http::request::Parts) -> Result<Json<GetExploreContextOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_explore_context", path: None, resource_ref: "" }).await?;
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.agent_run_id)?;
        let run = self.agent_runs.get(params.agent_run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("run is not in this repository", None));
        }
        let Some(task_id) = run.agent_task_id else {
            return Ok(Json(GetExploreContextOutput { task_id: None, pslc_preparation: false, resume_checkpoint: None, published_result: None }));
        };
        let checkpoint_id: Option<Uuid> = sqlx::query_scalar(
            "WITH RECURSIVE lineage AS (
                 SELECT id, parent_run_id FROM agent_run WHERE id = $1
                 UNION ALL
                 SELECT parent.id, parent.parent_run_id FROM agent_run parent JOIN lineage child ON child.parent_run_id = parent.id
             )
             SELECT checkpoint.id FROM agent_checkpoint checkpoint
             JOIN lineage ON lineage.id = checkpoint.run_id
             WHERE checkpoint.task_id = $2 AND checkpoint.state = 'PUBLISHED'
               AND checkpoint.expires_at > now() AND checkpoint.manifest->>'kind' = 'explore-loop'
             ORDER BY checkpoint.created_at DESC LIMIT 1",
        )
        .bind(params.agent_run_id)
        .bind(task_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to find this explore run's recovery checkpoint: {error}"), None))?;
        let resume_checkpoint = if let Some(checkpoint_id) = checkpoint_id {
            let checkpoint = self.checkpoints.get(checkpoint_id).await.map_err(Self::map_agent_run_error)?;
            if checkpoint_digest(metadata::canonical_json_bytes(&checkpoint.manifest)) != checkpoint.manifest_hash {
                return Err(McpError::internal_error("explore checkpoint manifest hash mismatch", None));
            }
            Some(self.checkpoint_output(checkpoint).await?)
        } else {
            None
        };

        if claims.agent_scope.tool_allowlist.as_ref().is_some_and(|tools| tools.iter().any(|tool| tool == "pslc-prepare")) {
            let proposed_value: Option<i64> = sqlx::query_scalar("SELECT proposed_value FROM pslc_workflow_attempt WHERE id = $1 AND agent_run_id = $2")
                .bind(task_id).bind(run.id).fetch_one(&self.db_pool).await
                .map_err(|error| McpError::internal_error(error.to_string(), None))?;
            return Ok(Json(GetExploreContextOutput {
                task_id: Some(task_id), pslc_preparation: true, resume_checkpoint,
                published_result: proposed_value.map(|value| serde_json::json!({"value":value})),
            }));
        }
        let Some(request) = metadata::PostgresConversationRepository::new(self.db_pool.clone())
            .explore_request_for_task(task_id).await.map_err(Self::map_conversation_error)? else {
                return Ok(Json(GetExploreContextOutput { task_id: Some(task_id), pslc_preparation: false, resume_checkpoint, published_result: None }));
            };
        let session = self.owned_conversation(repo_id, request.session_id).await?;
        let lineage: Vec<Uuid> = sqlx::query_scalar(
            "WITH RECURSIVE lineage AS (
                 SELECT id, parent_run_id FROM agent_run WHERE id = $1
                 UNION ALL
                 SELECT parent.id, parent.parent_run_id FROM agent_run parent JOIN lineage child ON child.parent_run_id = parent.id
             ) SELECT id FROM lineage",
        ).bind(params.agent_run_id).fetch_all(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to read the explore run lineage: {error}"), None))?;
        let lineage_ids = lineage.iter().map(Uuid::to_string).collect::<Vec<_>>();
        let published: Option<(String, bool, Option<String>, Option<serde_json::Value>)> = sqlx::query_as(
            "SELECT message.payload->>'text', COALESCE((message.payload->>'grounded')::boolean, false),
                    message.payload->>'agent_run_id', provenance.payload->'sources'
             FROM conversation_event message
             LEFT JOIN conversation_event provenance
               ON provenance.session_id = message.session_id AND provenance.kind = 'provenance'
              AND provenance.payload->>'agent_run_id' = message.payload->>'agent_run_id'
             WHERE message.session_id = $1 AND message.kind = 'message'
               AND message.payload->>'role' = 'agent'
               AND message.payload->>'agent_run_id' = ANY($2)
             ORDER BY message.sequence DESC LIMIT 1",
        ).bind(session.id).bind(&lineage_ids).fetch_optional(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to read the published explore answer: {error}"), None))?;
        let published_result = published.map(|(answer, grounded, source_run_id, sources)| serde_json::json!({
            "answer": answer,
            "grounded": grounded,
            "run_id": source_run_id,
            "sources": sources.unwrap_or_else(|| serde_json::json!([])),
        }));
        Ok(Json(GetExploreContextOutput { task_id: Some(task_id), pslc_preparation: false, resume_checkpoint, published_result }))
    }

    pub(crate) async fn publish_explore_result_impl(&self, params: PublishExploreResultParams, parts: http::request::Parts) -> Result<Json<PublishExploreResultOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "publish_explore_result", None).await?;
        self.validate_agent_run(repo_id, Some(params.agent_run_id), &claims.subject, claims.agent_scope.agent_run_id).await?;

        if params.answer.trim().is_empty() {
            return Err(McpError::invalid_request("answer must not be empty", None));
        }
        if params.answer.len() > EXPLORE_PUBLISH_MAX_ANSWER_BYTES || params.tool_calls.len() > EXPLORE_PUBLISH_MAX_TOOL_CALLS || params.sources.len() > EXPLORE_PUBLISH_MAX_SOURCES {
            return Err(McpError::invalid_request("the explore result is larger than the platform accepts", None));
        }

        let run = self.agent_runs.get(params.agent_run_id).await.map_err(|e| McpError::invalid_request(format!("agent_run_id is not readable: {e}"), None))?;
        let task_id = run.agent_task_id.ok_or_else(|| McpError::invalid_request("this run is not answering a conversation question", None))?;
        if claims.agent_scope.tool_allowlist.as_ref().is_some_and(|tools| tools.iter().any(|tool| tool == "pslc-prepare")) {
            Self::validate_bound_run(claims.agent_scope.agent_run_id, run.id)?;
            let value = params.answer.trim().strip_prefix("value=")
                .and_then(|value| value.parse::<i64>().ok()).filter(|value| *value > 0);
            let Some(value) = value.filter(|_| params.grounded) else {
                return Err(McpError::invalid_request("a PSLC answer must contain one grounded positive value=<integer>", None));
            };
            let saved = sqlx::query(
                "UPDATE pslc_workflow_attempt attempt SET proposed_value = $3
                   FROM pslc_workflow_instance instance, pslc_work_item item, pslc_demo_stand stand,
                        pslc_environment_access access, agent_run run
                  WHERE attempt.id = $1 AND attempt.agent_run_id = $2 AND run.id = $2
                    AND run.status IN ('created', 'running')
                    AND instance.id = attempt.instance_id AND instance.state = 'running'
                    AND instance.context_expires_at > now() AND instance.environment = item.environment
                    AND item.id = attempt.request_id AND item.status = 'bound'
                    AND stand.stand_id = item.stand_id AND stand.object_id = item.object_id
                    AND stand.environment = item.environment AND stand.current_show_id = item.show_id
                    AND access.environment = item.environment AND access.allowed AND access.valid_until > now()
                    AND (attempt.proposed_value IS NULL OR attempt.proposed_value = $3)",
            )
            .bind(task_id)
            .bind(run.id)
            .bind(value)
            .execute(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(error.to_string(), None))?;
            if saved.rows_affected() != 1 {
                return Err(McpError::invalid_request("PSLC attempt is ineligible or already has a different value", None));
            }
            return Ok(Json(PublishExploreResultOutput { session_id: None, sequences: Vec::new() }));
        }
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let link = conversations
            .explore_request_for_task(task_id)
            .await
            .map_err(Self::map_conversation_error)?
            .ok_or_else(|| McpError::invalid_request("this run is not answering a conversation question", None))?;
        let session = conversations.get_session(link.session_id).await.map_err(Self::map_conversation_error)?;
        if session.repo_id != repo_id {
            return Err(McpError::invalid_request("this run's question belongs to a conversation in another repository", None));
        }
        let trace_policy_source = self
            .enforce_agent_write_trace(repo_id, kind, Some(params.agent_run_id), run.repository_change_id, Some(task_id))
            .await?;

        let run_marker = params.agent_run_id.to_string();
        let mut planned: Vec<(String, &'static str, serde_json::Value)> = Vec::new();
        for (index, call) in params.tool_calls.iter().enumerate() {
            planned.push((
                format!("explore:{run_marker}:tool:{index}"),
                "tool",
                serde_json::json!({
                    "role": "agent", "agent_run_id": run_marker, "round": call.round, "name": call.name,
                    "arguments": call.arguments, "ok": call.ok, "error": call.error, "sources_found": call.sources,
                }),
            ));
        }
        planned.push((
            format!("explore:{run_marker}:provenance"),
            "provenance",
            serde_json::json!({
                "role": "agent", "agent_run_id": run_marker, "grounded": params.grounded,
                "sources": params.sources.iter().map(|s| serde_json::json!({"tool": s.tool, "kind": s.kind, "reference": s.reference, "revision": s.revision})).collect::<Vec<_>>(),
            }),
        ));
        planned.push((
            format!("explore:{run_marker}:answer"),
            "message",
            serde_json::json!({
                "role": "agent", "agent_run_id": run_marker, "text": params.answer, "grounded": params.grounded,
                "unverified_model_text": params.unverified_model_text,
            }),
        ));

        let mut sequences = Vec::with_capacity(planned.len());
        for (client_event_id, event_kind, payload) in planned {
            let (event, _) = conversations
                .append_event(NewConversationEvent { session_id: link.session_id, client_event_id, kind: event_kind.to_string(), actor_subject: claims.subject.clone(), payload })
                .await
                .map_err(Self::map_conversation_error)?;
            sequences.push(event.sequence);
        }

        self.accept_git_discovery_run_result(
            repo_id,
            task_id,
            params.agent_run_id,
            &params.answer,
            params.grounded,
            &params.sources,
            &params.tool_calls,
            &claims.subject,
        ).await?;

        let meta = ProvenanceMeta {
            session_id: Self::session_id_header(&parts),
            repository_change_id: run.repository_change_id,
            agent_task_id: Some(task_id),
            agent_run_id: Some(params.agent_run_id),
            trace_policy_source,
            ..Default::default()
        };
        self.record_provenance(repo_id, &claims.subject, kind, "publish_explore_result", &link.session_id.to_string(), None, &meta).await;
        Ok(Json(PublishExploreResultOutput { session_id: Some(link.session_id), sequences }))
    }

    /// A Git Discovery Explore task uses the same publication path as every
    /// other Explore run. When one is linked, validate its tool-backed Git
    /// sources and let SpecStore bind the result to the current durable visit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn accept_git_discovery_run_result(
        &self,
        repo_id: RepoId,
        task_id: Uuid,
        run_id: Uuid,
        answer: &str,
        grounded: bool,
        sources: &[ExploreSourceParam],
        tool_calls: &[ExploreToolTraceParam],
        recorded_by: &str,
    ) -> Result<(), McpError> {
        let linked_execution: Option<Option<Uuid>> = sqlx::query_scalar(
            "SELECT product_process_execution_id FROM agent_task WHERE id = $1 AND repo_id = $2",
        ).bind(task_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to inspect Explore task ownership: {error}"), None))?;
        let Some(Some(execution_id)) = linked_execution else {
            // Ordinary Explore questions retain their existing conversation-only behavior.
            return Ok(());
        };
        if !grounded || sources.is_empty() {
            return Err(McpError::invalid_request("Git Discovery requires a grounded Explore answer with Git sources", None));
        }
        let execution: Option<(Uuid, Option<String>, Option<Uuid>)> = sqlx::query_as(
            "SELECT repository_change_id, git_source_sha, explore_task_id FROM product_process_execution
              WHERE id = $1 AND repo_id = $2",
        ).bind(execution_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to inspect Git Discovery execution: {error}"), None))?;
        let Some((repository_change_id, Some(source_sha), Some(current_task_id))) = execution else {
            return Err(McpError::invalid_request("Explore task is not linked to a pinned Git Discovery visit", None));
        };
        if current_task_id != task_id {
            return Err(McpError::invalid_request("Explore task no longer owns the current Git Discovery visit", None));
        }
        let commit = common::Oid::new(source_sha.clone()).map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        let mut verified_sources = Vec::with_capacity(sources.len());
        for source in sources {
            let tool_name = source.tool.strip_prefix("mcp__").unwrap_or(&source.tool);
            let has_successful_trace = tool_calls.iter().any(|call| {
                call.name.strip_prefix("mcp__").unwrap_or(&call.name) == tool_name && call.ok && call.sources > 0
            });
            let path = source.reference.trim();
            if !has_successful_trace
                || !matches!(source.kind.as_str(), "file" | "specification" | "architecture")
                || path.is_empty()
                || path.starts_with('/')
                || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
            {
                return Err(McpError::invalid_request("Git Discovery source must be a repository-relative file returned by a successful Explore tool call", None));
            }
            match self.git_backend.read_blob_at_path(repo_id, commit.clone(), path).await {
                Ok(Some(_)) => verified_sources.push(spec::ProductProcessDiscoverySource::GitDocument { sha: source_sha.clone(), path: path.to_owned() }),
                Ok(None) => return Err(McpError::invalid_request("Git Discovery source does not exist at the pinned commit", None)),
                Err(error) => return Err(McpError::internal_error(format!("failed to verify Git Discovery source: {error}"), None)),
            }
        }
        self.spec.accept_git_discovery_run_result(
            repo_id,
            repository_change_id,
            execution_id,
            task_id,
            run_id,
            answer,
            &verified_sources,
            recorded_by,
        ).await.map_err(|error| McpError::invalid_request(format!("Git Discovery callback was rejected: {error}"), None))?;
        Ok(())
    }
}
