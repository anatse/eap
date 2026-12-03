//! The bodies of the tools about conversations, events and clarification, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn create_conversation_session_impl(&self, params: CreateConversationSessionParams, parts: http::request::Parts) -> Result<Json<ConversationSessionOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "create_conversation_session", path: None, resource_ref: "" }).await?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let input = metadata::NewConversationSession { repo_id, subject: claims.subject, title: params.title, mode: params.mode.as_deref().map(metadata::ConversationMode::parse).transpose().map_err(Self::map_conversation_error)?.unwrap_or(metadata::ConversationMode::Explore), intent_sha: params.intent_sha, spec_sha: params.spec_sha };
        let session = match params.client_key {
            Some(key) => conversations.create_session_idempotent(input, &key).await,
            None => conversations.create_session(input).await,
        }.map_err(Self::map_conversation_error)?;
        Ok(Json(session.into()))
    }

    pub(crate) async fn list_conversation_events_impl(&self, params: ConversationEventsParams, parts: http::request::Parts) -> Result<Json<ListConversationEventsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_conversation_events", path: None, resource_ref: "" }).await?;
        self.visible_conversation(&claims, repo_id, params.session_id, None).await?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let events = conversations
            .list_events(params.session_id, params.after_sequence.unwrap_or(0), params.limit.unwrap_or(100))
            .await
            .map_err(Self::map_conversation_error)?;
        Ok(Json(ListConversationEventsOutput { events: events.into_iter().map(Into::into).collect() }))
    }

    pub(crate) async fn append_conversation_event_impl(&self, params: AppendConversationEventParams, parts: http::request::Parts) -> Result<Json<ConversationEventOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "append_conversation_event", path: None, resource_ref: "" }).await?;
        self.visible_conversation(&claims, repo_id, params.session_id, None).await?;
        if params.client_event_id.trim().is_empty() {
            return Err(McpError::invalid_request("client_event_id must not be empty", None));
        }
        if !matches!(params.kind.as_str(), "message" | "tool" | "provenance" | "request") {
            return Err(McpError::invalid_request("kind must be message, tool, provenance, or request", None));
        }
        let payload = params.payload.into_value()?;
        metadata::refuse_reserved_shapes_on_plain_append(&params.kind, &payload).map_err(|e| McpError::invalid_request(e.to_string(), None))?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let (event, _) = conversations
            .append_event(metadata::NewConversationEvent { session_id: params.session_id, client_event_id: params.client_event_id, kind: params.kind, actor_subject: claims.subject, payload })
            .await
            .map_err(Self::map_conversation_error)?;
        Ok(Json(event.into()))
    }

    pub(crate) async fn ask_explorer_impl(&self, params: AskExplorerParams, parts: http::request::Parts) -> Result<Json<AskExplorerOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "ask_explorer", path: None, resource_ref: "" }).await?;
        let session = self.visible_conversation(&claims, repo_id, params.session_id, None).await?;
        if session.subject != claims.subject {
            return Err(McpError::invalid_request("conversation session belongs to another subject", None));
        }
        if session.mode != metadata::ConversationMode::Explore {
            return Err(McpError::invalid_request("this is an intent conversation: what is written here goes to the agent that writes the proposal, not to an explorer", None));
        }
        if params.question.trim().is_empty() || params.client_event_id.trim().is_empty() {
            return Err(McpError::invalid_request("question and client_event_id must not be empty", None));
        }
        let operations = self.spec.ensure_operations_change(repo_id).await
            .map_err(|e| McpError::internal_error(format!("failed to ensure operations change: {e}"), None))?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let (event, task, created) = metadata::conversation::request_explore(
            &self.db_pool, &conversations, self.agent_tasks.as_ref(), repo_id, params.session_id,
            &params.client_event_id, &claims.subject, &params.question, operations.id,
        ).await.map_err(Self::map_conversation_error)?;
        Ok(Json(AskExplorerOutput { event: event.into(), task_id: task.id, created }))
    }

    pub(crate) async fn get_conversation_history_impl(&self, params: GetConversationHistoryParams, parts: http::request::Parts) -> Result<Json<GetConversationHistoryOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Read, "get_conversation_history", None).await?;
        self.validate_agent_run(repo_id, Some(params.agent_run_id), &claims.subject, claims.agent_scope.agent_run_id).await?;
        let meta = ProvenanceMeta { session_id: Self::session_id_header(&parts), agent_run_id: Some(params.agent_run_id), ..Default::default() };
        let run = self.agent_runs.get(params.agent_run_id).await.map_err(|e| McpError::invalid_request(format!("agent_run_id is not readable: {e}"), None))?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let limit = params.limit.unwrap_or(CONVERSATION_HISTORY_DEFAULT_LIMIT).clamp(1, CONVERSATION_HISTORY_MAX_LIMIT);
        // Ok(Ok(..)): history; Ok(Err(reason)): a refusal to record; Err: a failure.
        type HistoryOutcome = Result<Result<(Uuid, Uuid, Vec<metadata::ExploreTurn>), &'static str>, McpError>;
        let outcome: HistoryOutcome = async {
            let Some(task_id) = run.agent_task_id else {
                return Ok(Err("this run is not answering a conversation question"));
            };
            let Some(link) = conversations.explore_request_for_task(task_id).await.map_err(Self::map_conversation_error)? else {
                return Ok(Err("this run is not answering a conversation question"));
            };
            let session = conversations.get_session(link.session_id).await.map_err(Self::map_conversation_error)?;
            if session.repo_id != repo_id {
                return Ok(Err("this run's question belongs to a conversation in another repository"));
            }
            let turns = conversations.explore_history_before_task(task_id, limit).await.map_err(Self::map_conversation_error)?;
            Ok(Ok((task_id, link.session_id, turns)))
        }
        .await;
        let (task_id, session_id, turns) = match outcome? {
            Ok(found) => found,
            Err(reason) => {
                self.record_provenance(repo_id, &claims.subject, kind, "get_conversation_history", &params.agent_run_id.to_string(), Some(&format!("error: {reason}")), &meta).await;
                return Err(McpError::invalid_request(reason, None));
            }
        };
        let meta = ProvenanceMeta { agent_task_id: Some(task_id), ..meta };
        self.record_provenance(repo_id, &claims.subject, kind, "get_conversation_history", &session_id.to_string(), None, &meta).await;
        Ok(Json(GetConversationHistoryOutput {
            turns: turns
                .into_iter()
                .map(|t| ConversationHistoryTurn { question: t.question, asked_at: t.asked_at, answer: t.answer, grounded: t.grounded, sources: t.sources.as_array().cloned().unwrap_or_default() })
                .collect(),
        }))
    }

    fn map_acceptance_error(error: common::Error) -> McpError {
        match error {
            common::Error::InvalidInput(message) => McpError::invalid_request(message, None),
            other => McpError::internal_error(other.to_string(), None),
        }
    }

    pub(crate) async fn submit_conversation_action_impl(&self, params: ConversationActionParams, parts: http::request::Parts) -> Result<Json<ConversationEventOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall {
            repo_id,
            action: Action::Write,
            tool: "submit_conversation_action",
            path: None,
            resource_ref: "",
        }).await?;
        let session = self.visible_conversation(&claims, repo_id, params.session_id, None).await?;
        if params.client_event_id.trim().is_empty() {
            return Err(McpError::invalid_request("client_event_id must not be empty", None));
        }
        if !matches!(params.action.as_str(), "clarification" | "approval" | "risk_approval" | "acceptance") {
            return Err(McpError::invalid_request("action must be clarification, approval, risk_approval, or acceptance", None));
        }
        // REQ-EVK-002: only a person accepts a change. An agent token is refused before any fact is read.
        // REQ-AAP-009: the same boundary holds the approval of a version and a risk approval --
        // on an agent-authored conversation the session's owner is the agent itself, so without
        // this check it could record the approval the adoption fence reads as a person's.
        if matches!(params.action.as_str(), "acceptance" | "approval" | "risk_approval") && matches!(kind, auth::pat::TokenKind::Agent) {
            return Err(McpError::invalid_request("only a person approves a version, carries a risk approval, or accepts a change; an agent token cannot submit this action", None));
        }
        if session.subject != claims.subject {
            return Err(McpError::invalid_request("conversation session belongs to another subject", None));
        }
        if session.intent_sha.as_deref() != Some(params.intent_sha.as_str())
            || session.spec_sha.as_deref() != Some(params.spec_sha.as_str())
        {
            return Err(McpError::invalid_request("conversation action version does not match the session", None));
        }
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        if params.action == "approval" && params.payload.get("new_intent_sha").is_some() {
            let object = params.payload.as_object().ok_or_else(|| McpError::invalid_request("approval payload must be an object", None))?;
            let new_intent_sha = object.get("new_intent_sha").and_then(serde_json::Value::as_str).unwrap_or_default().trim();
            let new_spec_sha = object.get("new_spec_sha").and_then(serde_json::Value::as_str).unwrap_or_default().trim();
            let clarification_event_id = object.get("clarification_event_id").and_then(serde_json::Value::as_str).ok_or_else(|| McpError::invalid_request("clarification_event_id is required", None))?.parse::<Uuid>().map_err(|_| McpError::invalid_request("clarification_event_id must be a UUID", None))?;
            if new_intent_sha.is_empty() || new_spec_sha.is_empty() || (new_intent_sha == params.intent_sha && new_spec_sha == params.spec_sha) {
                return Err(McpError::invalid_request("approval must name a different non-empty new intent/spec version", None));
            }
            let events = conversations.list_events(params.session_id, 0, 200).await.map_err(Self::map_conversation_error)?;
            let clarification = events.iter().find(|event| event.id == clarification_event_id).ok_or_else(|| McpError::invalid_request("clarification event is not in this conversation", None))?;
            if clarification.kind != "request" || clarification.payload.get("action").and_then(serde_json::Value::as_str) != Some("clarification") {
                return Err(McpError::invalid_request("approval must reference a typed clarification request", None));
            }
            let task_ids = object.get("applicable_task_ids").and_then(serde_json::Value::as_array).ok_or_else(|| McpError::invalid_request("applicable_task_ids is required", None))?.iter().map(|value| value.as_str().ok_or_else(|| McpError::invalid_request("applicable_task_ids must contain UUID strings", None))?.parse::<Uuid>().map_err(|_| McpError::invalid_request("applicable_task_ids must contain UUID strings", None))).collect::<Result<Vec<_>, _>>()?;
            if task_ids.is_empty() { return Err(McpError::invalid_request("applicable_task_ids must not be empty", None)); }
            for task_id in &task_ids {
                let task = self.agent_tasks.get(*task_id).await.map_err(|error| McpError::invalid_request(error.to_string(), None))?;
                if task.repo_id != repo_id || task.status != AgentTaskStatus::Blocked {
                    return Err(McpError::invalid_request(format!("task {task_id} is not a blocked task in this repository"), None));
                }
            }
            let changed_paths = object.get("changed_paths").and_then(serde_json::Value::as_array).map(|paths| paths.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect::<Vec<_>>()).unwrap_or_default();
            let impact = self.impact_analysis.analyze(&claims, repo_id, &changed_paths).await.map_err(|error| McpError::invalid_request(error.to_string(), None))?;
            let impact = serde_json::to_value(impact).map_err(|error| McpError::internal_error(format!("failed to serialize impact analysis: {error}"), None))?;
            let (event, _, inserted) = conversations.approve_version(params.session_id, &params.intent_sha, &params.spec_sha, new_intent_sha, new_spec_sha, &claims.subject, kind.as_str(), &params.client_event_id, Some(clarification_event_id), &impact, &task_ids).await.map_err(Self::map_conversation_error)?;
            if inserted { for task_id in &task_ids { self.agent_tasks.reopen_for_new_attempt(*task_id).await.map_err(|error| McpError::invalid_request(error.to_string(), None))?; } }
            return Ok(Json(event.into()));
        }
        // Follow-up 3a835703: an acceptance over MCP is the acceptance of the REST action route -- the facts first, then the event, then
        // the statement in Evidence (REQ-EVK-002). Archiving the spec change stays with `accept_change`.
        let mut accepted = None;
        if params.action == "acceptance" {
            let service = self.conversation_acceptance.clone().ok_or_else(|| McpError::invalid_request("acceptance is not available on this gateway", None))?;
            let object = params.payload.as_object().ok_or_else(|| McpError::invalid_request("acceptance payload must be an object", None))?;
            let repository_change_id = object.get("repository_change_id").and_then(serde_json::Value::as_str)
                .ok_or_else(|| McpError::invalid_request("acceptance requires repository_change_id", None))?
                .parse::<Uuid>().map_err(|_| McpError::invalid_request("repository_change_id must be a UUID", None))?;
            let commit_sha = object.get("commit_sha").and_then(serde_json::Value::as_str)
                .ok_or_else(|| McpError::invalid_request("acceptance requires commit_sha", None))?.trim().to_owned();
            let target = conversation_acceptance::AcceptanceTarget { repository_change_id, commit_sha };
            let request = conversation_acceptance::AcceptanceRequest { session_id: params.session_id, intent_sha: params.intent_sha.clone(), spec_sha: params.spec_sha.clone(), client_event_id: params.client_event_id.clone() };
            let missing = service.missing(repo_id, &target, &request).await.map_err(Self::map_acceptance_error)?;
            if !missing.is_empty() {
                return Err(McpError::invalid_request(format!("acceptance refused, missing: {}", missing.join(", ")), None));
            }
            accepted = Some((service, target));
        }
        if params.action == "approval" {
            let (event, _, _) = conversations
                .approve_version(
                    params.session_id,
                    &params.intent_sha,
                    &params.spec_sha,
                    &params.intent_sha,
                    &params.spec_sha,
                    &claims.subject,
                    kind.as_str(),
                    &params.client_event_id,
                    None,
                    &serde_json::json!({}),
                    &[],
                )
                .await
                .map_err(Self::map_conversation_error)?;
            return Ok(Json(event.into()));
        }
        let payload = serde_json::json!({
            "action": params.action,
            "intent_sha": params.intent_sha,
            "spec_sha": params.spec_sha,
            "payload": params.payload,
        });
        let (event, _) = conversations.append_event(NewConversationEvent {
            session_id: params.session_id,
            client_event_id: params.client_event_id,
            kind: "request".to_string(),
            actor_subject: claims.subject.clone(),
            payload,
        }).await.map_err(Self::map_conversation_error)?;
        // A replay writes the statement if the first attempt stopped after the event.
        if let Some((service, target)) = accepted {
            service.record(repo_id, &target, &claims.subject).await.map_err(Self::map_acceptance_error)?;
        }
        Ok(Json(event.into()))
    }

    pub(crate) async fn request_clarification_impl(&self, params: RequestClarificationParams, parts: http::request::Parts) -> Result<Json<RequestClarificationOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall {
            repo_id,
            action: Action::Write,
            tool: "request_clarification",
            path: None,
            resource_ref: &params.session_id.to_string(),
        }).await?;
        let run = self.agent_runs.get(params.agent_run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != claims.subject {
            return Err(McpError::invalid_request("agent run is not owned by this subject in this repository", None));
        }
        Self::validate_bound_run(claims.agent_scope.agent_run_id, run.id)?;
        if run.status != AgentRunStatus::Running {
            return Err(McpError::invalid_request("clarification can only be requested by a running Agent Run", None));
        }
        if run.grant_id.is_none() {
            return Err(McpError::invalid_request("the running Agent Run has no revocable grant", None));
        }
        let task_id = run.agent_task_id.ok_or_else(|| McpError::invalid_request("this run is not bound to an agent task", None))?;
        let task = self.owned_task(repo_id, task_id).await?;
        if task.status != AgentTaskStatus::InProgress {
            return Err(McpError::invalid_request("the run's task is not active", None));
        }
        if params.question.trim().is_empty() || params.proposed_diff.trim().is_empty() {
            return Err(McpError::invalid_request("question and proposed_diff must not be empty", None));
        }
        if params.question.len() > 16 * 1024 || params.proposed_diff.len() > 64 * 1024 {
            return Err(McpError::invalid_request("clarification request is too large", None));
        }
        let checkpoint = self.checkpoints.get(params.checkpoint_id).await.map_err(|error| McpError::invalid_request(format!("checkpoint is not readable: {error}"), None))?;
        if checkpoint.run_id != run.id || checkpoint.task_id != task_id || checkpoint.state != CheckpointState::Published {
            return Err(McpError::invalid_request("checkpoint must be a published checkpoint of this run and task", None));
        }
        let session = self.visible_conversation(&claims, repo_id, params.session_id, Some(run.id)).await?;
        if session.intent_sha.as_deref() != Some(params.intent_sha.as_str())
            || session.spec_sha.as_deref() != Some(params.spec_sha.as_str())
        {
            return Err(McpError::invalid_request("clarification version does not match the conversation's approved intent/spec pair", None));
        }

        let task = self.agent_tasks.block(task_id, &claims.subject).await.map_err(Self::map_task_error)?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let event_payload = serde_json::json!({
            "action": "clarification",
            "intent_sha": params.intent_sha,
            "spec_sha": params.spec_sha,
            "payload": {
                "version": "clarification-v1",
                "question": params.question,
                "proposed_diff": params.proposed_diff,
                "agent_run_id": run.id,
                "agent_task_id": task_id,
                "checkpoint_id": checkpoint.id,
            },
        });
        let (event, _) = conversations.append_event(NewConversationEvent {
            session_id: session.id,
            client_event_id: format!("clarification:{}:{}", run.id, checkpoint.id),
            kind: "request".to_string(),
            actor_subject: claims.subject.clone(),
            payload: event_payload,
        }).await.map_err(Self::map_conversation_error)?;
        let transitioned = self.agent_runs.transition(
            run.id,
            &claims.subject,
            AgentRunStatus::WaitingFeedback,
            Some("Waiting for an explicit clarification of the approved intent"),
            Some("clarification_requested"),
            &metadata::AgentRunUsageReport::default(),
        ).await.map_err(Self::map_agent_run_error)?;
        let mut grant_revoked = false;
        if let Some(grant_id) = transitioned.grant_id {
            auth::pat::revoke(&self.db_pool, grant_id, &claims.subject).await
                .map_err(|error| McpError::internal_error(format!("clarification was recorded but the run grant could not be revoked: {error}"), None))?;
            grant_revoked = true;
            self.record_provenance(
                repo_id,
                &claims.subject,
                kind,
                "revoke_agent_run_grant",
                &grant_id.to_string(),
                None,
                &ProvenanceMeta { agent_run_id: Some(run.id), ..Default::default() },
            ).await;
        }
        Ok(Json(RequestClarificationOutput {
            event: event.into(),
            agent_run_id: run.id,
            agent_task_id: task.id,
            checkpoint_id: checkpoint.id,
            task_status: task.status.as_str().to_string(),
            run_status: transitioned.status.as_str().to_string(),
            grant_revoked,
        }))
    }
}
