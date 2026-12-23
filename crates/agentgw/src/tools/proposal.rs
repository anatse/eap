//! The bodies of the tools about proposals and requests for input, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;
use sqlx::Connection;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredProposalCandidate {
    slug: String,
    title: String,
    intent: String,
    proposal: String,
    design: String,
    tasks: String,
    specs: Vec<ProposalSpecFileParam>,
    /// The change's `scope.yaml`, in declared order. Part of the durable
    /// candidate so a repair keeps (or deliberately replaces) it instead of
    /// silently falling back to the proposal repository.
    #[serde(default)]
    repositories: Vec<Uuid>,
    /// D-01 (REQ-SDEL-001): the change's `change.yaml`, verbatim. Empty
    /// means a `functional` change, the historical default.
    #[serde(default)]
    change_class_yaml: String,
}

impl StoredProposalCandidate {
    fn hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut canonical = self.clone();
        canonical
            .specs
            .sort_by(|left, right| left.capability.cmp(&right.capability));
        Sha256::digest(serde_json::to_vec(&canonical).expect("proposal candidate serializes"))
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn apply(&mut self, patches: &[ProposalRepairPatchParam]) -> Result<(), String> {
        if patches.len() > 8 {
            return Err("a proposal repair may contain at most eight patches".to_string());
        }
        let total_bytes: usize = patches
            .iter()
            .map(|patch| patch.expected_text.len() + patch.replacement_text.len())
            .sum();
        if total_bytes > 16 * 1024 {
            return Err("a proposal repair may replace at most 16 KiB".to_string());
        }
        for patch in patches {
            if patch.expected_text.is_empty()
                || patch.expected_text.len() > 8192
                || patch.replacement_text.len() > 8192
            {
                return Err("each proposal repair patch must contain 1..=8192 bytes of expected text and at most 8192 bytes of replacement text".to_string());
            }
            let text = match patch.path.as_str() {
                "intent" => &mut self.intent,
                "proposal" => &mut self.proposal,
                "design" => &mut self.design,
                "tasks" => &mut self.tasks,
                path if path.starts_with("specs/") && path.ends_with("/spec.md") => {
                    let capability = path
                        .strip_prefix("specs/")
                        .and_then(|path| path.strip_suffix("/spec.md"))
                        .unwrap_or_default();
                    if !spec::is_valid_slug(capability) || capability.contains('/') {
                        return Err(format!("invalid proposal repair path {:?}", patch.path));
                    }
                    &mut self
                        .specs
                        .iter_mut()
                        .find(|file| file.capability == capability)
                        .ok_or_else(|| {
                            format!(
                                "proposal repair path {:?} is not in the candidate",
                                patch.path
                            )
                        })?
                        .content
                }
                _ => return Err(format!("invalid proposal repair path {:?}", patch.path)),
            };
            let matches = text
                .match_indices(&patch.expected_text)
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            if matches.len() != 1 {
                return Err(format!(
                    "proposal repair text must match exactly once in {:?}; matched {} times",
                    patch.path,
                    matches.len()
                ));
            }
            let start = matches[0];
            text.replace_range(
                start..start + patch.expected_text.len(),
                &patch.replacement_text,
            );
        }
        self.specs
            .sort_by(|left, right| left.capability.cmp(&right.capability));
        Ok(())
    }
}

fn missing_sources(problems: &[spec::ProposalProblem]) -> Vec<ProposalMissingSourceOutput> {
    problems
        .iter()
        .filter(|problem| problem.code == "source_not_seen")
        .filter_map(|problem| {
            let (kind, rest) = problem.detail.split_once(' ')?;
            let reference = rest.split(" was not returned").next()?.to_owned();
            Some(ProposalMissingSourceOutput {
                kind: kind.to_owned(),
                path: (kind == "file").then(|| reference.clone()),
                reference,
                source_sha: None,
                range: None,
            })
        })
        .collect()
}

impl AgentGateway {
    /// Resolves the repositories a proposal's `scope.yaml` declares into the
    /// paths the task-binding check needs, and refuses a scope the System does
    /// not own. The proposal repository itself needs no membership check: a
    /// change may be drafted there before the System knows its role.
    async fn proposal_scope(
        &self,
        _claims: &Claims,
        proposal_repo: RepoId,
        declared: &[Uuid],
        system_ids: &std::collections::BTreeSet<Uuid>,
    ) -> Result<(Vec<spec::TaskRepositoryScope>, Vec<spec::ProposalProblem>), McpError> {
        if declared.len() > 100 {
            return Err(McpError::invalid_request(
                "a proposal may declare at most 100 repositories in its scope",
                None,
            ));
        }
        let mut problems = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut scope = Vec::with_capacity(declared.len());
        for raw in declared {
            let repository_id = RepoId::new(*raw);
            if !seen.insert(*raw) {
                problems.push(spec::ProposalProblem {
                    code: "repository_scope_duplicate",
                    subject: raw.to_string(),
                    detail: format!("repository {raw} is declared more than once in the proposal scope; scope.yaml may name a repository only once"),
                });
                continue;
            }
            // Deliberately no per-repository read check here. A proposal run's
            // grant is scoped to the repository it writes the proposal in, but
            // the change is about the System: the author must be able to name
            // the implementation repositories it is planning work for. Naming
            // one grants nothing -- adoption still needs rights in that
            // repository, and a person reviews the scope before it is approved.
            // What must hold is that the repository exists and belongs to this
            // proposal's System.
            let repository = match self.metadata.get_repository(repository_id).await {
                Ok(repository) => repository,
                Err(_) => {
                    problems.push(spec::ProposalProblem {
                        code: "repository_scope_unknown",
                        subject: raw.to_string(),
                        detail: format!("repository {raw} is not a repository this platform knows"),
                    });
                    continue;
                }
            };
            if repository_id != proposal_repo {
                let memberships = self
                    .system_repositories
                    .list_for_repo(repository_id)
                    .await
                    .map_err(|e| {
                        McpError::internal_error(
                            format!("failed to resolve the scope repository's Systems: {e}"),
                            None,
                        )
                    })?;
                if !memberships
                    .iter()
                    .any(|membership| system_ids.contains(&membership.system_id.as_uuid()))
                {
                    problems.push(spec::ProposalProblem {
                        code: "repository_scope_outside_system",
                        subject: repository.path.to_string(),
                        detail: format!(
                            "repository {:?} is not part of this proposal's System; a change's scope may only name repositories of the System it belongs to",
                            repository.path.as_str()
                        ),
                    });
                    continue;
                }
            }
            scope.push(spec::TaskRepositoryScope {
                repository_id: *raw,
                path: repository.path.to_string(),
            });
        }
        Ok((scope, problems))
    }

    /// The exact proposal and compare-and-swap base this task is allowed to revise.
    /// Review follow-ups keep their existing behavior and have no user-selected base.
    async fn followed_proposal(
        &self,
        run_id: Uuid,
    ) -> Result<Option<(String, Uuid, Option<String>, bool, bool)>, McpError> {
        sqlx::query_as(
            "SELECT mr.source_branch, mr.id, request.expected_base_sha, task.task_kind = 'review_follow_up', request.request_mode = 'amendment'
               FROM agent_run run
               JOIN agent_task task ON task.id = run.agent_task_id
               LEFT JOIN conversation_proposal_request request ON request.agent_task_id = task.id
               JOIN merge_request mr ON mr.id = COALESCE(request.target_merge_request_id, task.merge_request_id)
              WHERE (task.task_kind = 'review_follow_up' OR request.request_mode IN ('revision', 'amendment'))
                AND run.id = $1",
        )
            .bind(run_id)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read the review follow-up's proposal: {error}"), None))
    }

    /// The open issues (review tasks) at the root of the merge request's discussions.
    async fn open_review_issues(
        &self,
        mr_id: Uuid,
    ) -> Result<Vec<metadata::CommitComment>, McpError> {
        let comments = self
            .commit_comments
            .list_comments_for_mr(mr_id)
            .await
            .map_err(|e| {
                McpError::internal_error(
                    format!("failed to list the merge request's comments: {e}"),
                    None,
                )
            })?;
        Ok(comments
            .into_iter()
            .filter(|c| {
                c.parent_id.is_none()
                    && c.category == Some(metadata::CommentCategory::Issue)
                    && c.review_state == Some(metadata::ReviewTaskState::Open)
            })
            .collect())
    }

    pub(crate) async fn get_proposal_context_impl(
        &self,
        params: GetProposalContextParams,
        parts: http::request::Parts,
    ) -> Result<Json<GetProposalContextOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(
            &parts,
            &claims,
            kind,
            ToolCall {
                repo_id,
                action: Action::Read,
                tool: "get_proposal_context",
                path: None,
                resource_ref: "",
            },
        )
        .await?;
        self.validate_agent_run(
            repo_id,
            Some(params.agent_run_id),
            &claims.subject,
            claims.agent_scope.agent_run_id,
        )
        .await?;
        let run = self
            .agent_runs
            .get(params.agent_run_id)
            .await
            .map_err(Self::map_agent_run_error)?;
        let Some(task_id) = run.agent_task_id else {
            return Err(McpError::invalid_request(
                "this run has no task, so no proposal request",
                None,
            ));
        };
        let Some(request) =
            metadata::conversation::proposal_request_for_task(&self.db_pool, task_id)
                .await
                .map_err(Self::map_conversation_error)?
        else {
            return Err(McpError::invalid_request(
                "this run's task carries no proposal request",
                None,
            ));
        };
        let session = self.owned_conversation(repo_id, request.session_id).await?;
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let events = conversations
            .list_events(session.id, 0, 500)
            .await
            .map_err(Self::map_conversation_error)?;
        // ITD-R01 (intent-to-delivery-short-path): an intent session linked to
        // an exploration carries that research context into the proposal — the
        // source session's messages are read through the durable
        // `session_linked` provenance, oldest first, before the intent
        // session's own dialogue.
        let linked_source: Option<Uuid> = events
            .iter()
            .rev()
            .find(|event| {
                event.kind == "provenance"
                    && event.payload.get("action").and_then(serde_json::Value::as_str) == Some("session_linked")
            })
            .and_then(|event| event.payload.get("source_session_id").and_then(serde_json::Value::as_str))
            .and_then(|id| Uuid::parse_str(id).ok());
        let mut messages: Vec<ProposalContextMessage> = Vec::new();
        if let Some(source_session_id) = linked_source {
            let source_events = conversations
                .list_events(source_session_id, 0, 500)
                .await
                .map_err(Self::map_conversation_error)?;
            // ITD-R01, review round 2: the source is read only through the
            // same visibility the owner has -- the propose worker acts on the
            // session owner's behalf, so an exploration they cannot see
            // contributes nothing (and its existence is not disclosed).
            if let Ok(source_session) = conversations.get_session(source_session_id).await {
                if source_session.repo_id == repo_id && source_session.is_visible_to(&session.subject) {
                    messages.extend(source_events.iter().filter(|event| event.kind == "message").filter_map(|event| {
                        let text = event.payload.get("text").and_then(serde_json::Value::as_str)?;
                        Some(ProposalContextMessage {
                            sequence: event.sequence,
                            actor_subject: event.actor_subject.clone(),
                            text: format!("[explore] {}", text.chars().take(4000).collect::<String>()),
                        })
                    }));
                }
            }
        }
        messages.extend(
            events
                .iter()
                .filter(|event| event.kind == "message")
                .filter_map(|event| {
                    let text = event
                        .payload
                        .get("text")
                        .and_then(serde_json::Value::as_str)?;
                    Some(ProposalContextMessage {
                        sequence: event.sequence,
                        actor_subject: event.actor_subject.clone(),
                        text: text.chars().take(4000).collect(),
                    })
                }),
        );
        // ITD-R01, review round 3 (P0): the version a worker must serve is
        // the pair the person approved WHEN THE REQUEST WAS MADE, durably
        // recorded on the request itself; "approve A -> request A -> publish
        // B -> context" must give the worker A, never B.
        let effective_intent = request.intent_sha.clone().or_else(|| session.intent_sha.clone());
        let effective_spec = request.spec_sha.clone().or_else(|| session.spec_sha.clone());
        // ITD-R01, review rounds 2-3: the worker builds its assignment from
        // the instruction and these messages, so the APPROVED intent/spec
        // content must be among them -- verbatim and in full. The publication
        // is read by its own pair query (not by scanning the first 500
        // events) and is never truncated: a silently partial intent would be
        // approved as one thing and delivered as another.
        let approved_payload: Option<serde_json::Value> = match (effective_intent.as_deref(), effective_spec.as_deref()) {
            (Some(current_intent), Some(current_spec)) => sqlx::query_scalar(
                "SELECT payload FROM conversation_event
                  WHERE session_id = $1 AND kind = 'provenance'
                    AND payload->>'action' = 'version_published'
                    AND payload->>'intent_sha' = $2
                    AND payload->>'spec_sha' = $3
                  ORDER BY sequence DESC LIMIT 1",
            )
            .bind(session.id)
            .bind(current_intent)
            .bind(current_spec)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read the approved version content: {error}"), None))?,
            _ => None,
        };
        if let Some(approved) = approved_payload {
            let approved_intent = approved.get("intent_text").and_then(serde_json::Value::as_str).unwrap_or_default();
            if !approved_intent.is_empty() {
                messages.push(ProposalContextMessage {
                    sequence: i64::MAX - 2,
                    actor_subject: session.subject.clone(),
                    text: format!("[approved intent] {approved_intent}"),
                });
            }
            if let Some(specs) = approved.get("specs").and_then(serde_json::Value::as_array) {
                for file in specs {
                    let capability = file.get("capability").and_then(serde_json::Value::as_str).unwrap_or_default();
                    let content = file.get("content").and_then(serde_json::Value::as_str).unwrap_or_default();
                    if !content.is_empty() {
                        messages.push(ProposalContextMessage {
                            sequence: i64::MAX - 1,
                            actor_subject: session.subject.clone(),
                            text: format!("[approved spec: {capability}] {content}"),
                        });
                    }
                }
            }
        }
        let published_payload: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT event.payload FROM conversation_event event
             WHERE event.session_id = $1
               AND event.kind = 'provenance'
               AND event.payload->>'action' IN ('proposal_created', 'proposal_updated')
               AND EXISTS (
                   SELECT 1 FROM agent_run run
                    WHERE run.agent_task_id = $2
                      AND run.id::TEXT = event.payload->>'agent_run_id'
               )
             ORDER BY event.sequence DESC LIMIT 1",
        )
        .bind(session.id)
        .bind(task_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| {
            McpError::internal_error(
                format!("failed to read published proposal state: {error}"),
                None,
            )
        })?;
        let published_proposal = published_payload
            .as_ref()
            .map(|event| serde_json::json!({
                "outcome": if event.get("action").and_then(serde_json::Value::as_str) == Some("proposal_updated") { "updated" } else { "created" },
                "branch": event.get("branch"),
                "commit": event.get("commit"),
                "merge_request_id": event.get("merge_request_id"),
                "intent_sha": event.get("intent_sha"),
                "spec_sha": event.get("spec_sha"),
                "repositories": event.get("repositories"),
            }));
        let checkpoint_id: Option<Uuid> = sqlx::query_scalar(
            "WITH RECURSIVE lineage AS (
                 SELECT id, parent_run_id FROM agent_run WHERE id = $1
                 UNION ALL
                 SELECT parent.id, parent.parent_run_id FROM agent_run parent JOIN lineage child ON child.parent_run_id = parent.id
             )
             SELECT checkpoint.id FROM agent_checkpoint checkpoint
             JOIN lineage ON lineage.id = checkpoint.run_id
             WHERE checkpoint.task_id = $2 AND checkpoint.state = 'PUBLISHED'
               AND checkpoint.expires_at > now() AND checkpoint.manifest->>'kind' = 'propose-loop'
             ORDER BY checkpoint.created_at DESC LIMIT 1",
        )
        .bind(params.agent_run_id)
        .bind(task_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to find this proposal run's recovery checkpoint: {error}"), None))?;
        let resume_checkpoint = if let Some(checkpoint_id) = checkpoint_id {
            let checkpoint = self
                .checkpoints
                .get(checkpoint_id)
                .await
                .map_err(Self::map_agent_run_error)?;
            if checkpoint_digest(metadata::canonical_json_bytes(&checkpoint.manifest))
                != checkpoint.manifest_hash
            {
                return Err(McpError::internal_error(
                    "proposal checkpoint manifest hash mismatch",
                    None,
                ));
            }
            Some(self.checkpoint_output(checkpoint).await?)
        } else {
            None
        };
        conversations
            .append_event(metadata::NewConversationEvent {
                session_id: session.id,
                client_event_id: format!("propose:{}:started", params.agent_run_id),
                kind: "provenance".to_string(),
                actor_subject: claims.subject.clone(),
                payload: serde_json::json!({ "action": "proposal_started", "agent_run_id": params.agent_run_id.to_string(), "task_id": task_id.to_string() }),
            })
            .await
            .map_err(Self::map_conversation_error)?;
        let followed = self.followed_proposal(params.agent_run_id).await?;
        let (open_review_remarks, proposal_slug, revision_target, amendment_target) =
            match &followed {
                Some((branch, mr_id, expected_base_sha, review_follow_up, amendment)) => (
                    if *review_follow_up {
                        self.open_review_issues(*mr_id)
                            .await?
                            .into_iter()
                            .map(|c| ProposalReviewRemark {
                                comment_id: c.id,
                                body: c.body.chars().take(4000).collect(),
                                file_path: c.file_path,
                                line: c.line,
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                    branch
                        .strip_prefix(&format!("agent/proposal/{}/", session.id))
                        .map(str::to_owned),
                    expected_base_sha.as_ref().map(|expected_base_sha| {
                        ProposalRevisionTargetContext {
                            merge_request_id: *mr_id,
                            expected_base_sha: expected_base_sha.clone(),
                        }
                    }),
                    *amendment,
                ),
                None => (Vec::new(), None, None, false),
            };
        Ok(Json(GetProposalContextOutput {
            session_id: session.id,
            task_id,
            instruction: request.instruction,
            intent_sha: effective_intent,
            spec_sha: effective_spec,
            messages,
            resume_checkpoint,
            published_proposal,
            open_review_remarks,
            proposal_slug,
            revision_target,
            amendment_target,
        }))
    }

    pub(crate) async fn request_proposal_impl(
        &self,
        params: RequestProposalParams,
        parts: http::request::Parts,
    ) -> Result<Json<RequestProposalOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(
            &parts,
            &claims,
            kind,
            ToolCall {
                repo_id,
                action: Action::Write,
                tool: "request_proposal",
                path: None,
                resource_ref: "",
            },
        )
        .await?;
        let session = self
            .visible_conversation(&claims, repo_id, params.session_id, None)
            .await?;
        if session.subject != claims.subject {
            return Err(McpError::invalid_request(
                "conversation session belongs to another subject",
                None,
            ));
        }
        let operations = self
            .spec
            .ensure_operations_change(repo_id)
            .await
            .map_err(|e| {
                McpError::internal_error(format!("failed to ensure operations change: {e}"), None)
            })?;
        let (selected_target, request_mode) = match (
            params.revision_target.as_ref(),
            params.amendment_target.as_ref(),
        ) {
            (Some(target), None) => (Some(target), "revision"),
            (None, Some(target)) => (Some(target), "amendment"),
            (None, None) => (None, "initial"),
            (Some(_), Some(_)) => {
                return Err(McpError::invalid_request(
                    "choose either revision_target or amendment_target",
                    None,
                ));
            }
        };
        let revision_target =
            selected_target.map(|target| metadata::conversation::ProposalRevisionTarget {
                merge_request_id: target.merge_request_id,
                expected_base_sha: target.expected_base_sha.clone(),
                request_mode: request_mode.to_string(),
            });
        let (task, _link, created) = metadata::conversation::request_proposal(
            &self.db_pool,
            self.agent_tasks.as_ref(),
            repo_id,
            params.session_id,
            &params.client_event_id,
            &claims.subject,
            &params.instruction,
            operations.id,
            revision_target.as_ref(),
        )
        .await
        .map_err(Self::map_conversation_error)?;
        Ok(Json(RequestProposalOutput {
            task_id: task.id,
            created,
            request_mode: _link.request_mode,
        }))
    }

    pub(crate) async fn submit_proposal_impl(
        &self,
        params: SubmitProposalParams,
        parts: http::request::Parts,
    ) -> Result<Json<SubmitProposalOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(
            &parts,
            &claims,
            kind,
            ToolCall {
                repo_id,
                action: Action::Write,
                tool: "submit_proposal",
                path: None,
                resource_ref: "",
            },
        )
        .await?;
        self.validate_agent_run(
            repo_id,
            Some(params.agent_run_id),
            &claims.subject,
            claims.agent_scope.agent_run_id,
        )
        .await?;
        let session = self
            .visible_conversation(
                &claims,
                repo_id,
                params.session_id,
                Some(params.agent_run_id),
            )
            .await?;
        if session.subject != claims.subject
            && !self
                .run_carries_proposal_request(params.agent_run_id, params.session_id)
                .await?
        {
            return Err(McpError::invalid_request(
                "conversation session belongs to another subject, and this run carries no proposal request for it",
                None,
            ));
        }
        if params.client_event_id.trim().is_empty() {
            return Err(McpError::invalid_request(
                "client_event_id must not be empty",
                None,
            ));
        }
        // A dedicated connection owns the advisory transaction lock while service queries use
        // the pool. This costs one database connection per active submit and avoids pool starvation.
        let connect_options = self.db_pool.connect_options();
        let mut proposal_guard = sqlx::PgConnection::connect_with(connect_options.as_ref())
            .await
            .map_err(|error| {
                McpError::internal_error(
                    format!("failed to connect for proposal serialization: {error}"),
                    None,
                )
            })?;
        sqlx::query("BEGIN")
            .execute(&mut proposal_guard)
            .await
            .map_err(|error| {
                McpError::internal_error(
                    format!("failed to begin proposal serialization: {error}"),
                    None,
                )
            })?;
        let locked: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(params.session_id.to_string())
                .fetch_one(&mut proposal_guard)
                .await
                .map_err(|error| {
                    McpError::internal_error(
                        format!("failed to lock the proposal candidate: {error}"),
                        None,
                    )
                })?;
        if !locked {
            sqlx::query("ROLLBACK")
                .execute(&mut proposal_guard)
                .await
                .ok();
            return Err(McpError::invalid_request(
                "another proposal submission is in progress; retry with the same client_event_id",
                None,
            ));
        }
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let events = conversations
            .list_events(params.session_id, 0, 500)
            .await
            .map_err(Self::map_conversation_error)?;
        let run = params.agent_run_id.to_string();
        let action_of = |event: &metadata::ConversationEvent| {
            event
                .payload
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        // Resolve a successful retry before checking its now-stale candidate hash.
        if let Some(existing) = events
            .iter()
            .find(|event| event.client_event_id == params.client_event_id)
        {
            let action = action_of(existing);
            if matches!(
                action.as_deref(),
                Some("proposal_created") | Some("proposal_updated")
            ) {
                if existing
                    .payload
                    .get("agent_run_id")
                    .and_then(serde_json::Value::as_str)
                    != Some(run.as_str())
                {
                    return Err(McpError::invalid_request(
                        "client_event_id was already used by another run",
                        None,
                    ));
                }
                let text = |key: &str| {
                    existing
                        .payload
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                };
                return Ok(Json(SubmitProposalOutput {
                    outcome: if action.as_deref() == Some("proposal_updated") {
                        "updated".into()
                    } else {
                        "created".into()
                    },
                    attempt: existing
                        .payload
                        .get("attempt")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0),
                    problems: Vec::new(),
                    candidate_hash: None,
                    missing_sources: Vec::new(),
                    branch: text("branch"),
                    commit: text("commit"),
                    merge_request_id: text("merge_request_id").and_then(|v| v.parse().ok()),
                    repositories: existing
                        .payload
                        .get("repositories")
                        .and_then(serde_json::Value::as_array)
                        .map(|ids| {
                            ids.iter()
                                .filter_map(serde_json::Value::as_str)
                                .filter_map(|id| id.parse().ok())
                                .collect()
                        })
                        .unwrap_or_default(),
                }));
            }
            return Err(McpError::invalid_request(
                "client_event_id was already used for another event",
                None,
            ));
        }
        let of_this_run = |event: &&metadata::ConversationEvent| {
            event.kind == "provenance"
                && event
                    .payload
                    .get("agent_run_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(run.as_str())
        };
        if events.iter().filter(of_this_run).any(|event| {
            matches!(
                action_of(event).as_deref(),
                Some("proposal_invalid" | "proposal_input_needed")
            )
        }) {
            return Err(McpError::invalid_request(
                "this run already ended (proposal_invalid, or it asked for input); a new run must write the proposal",
                None,
            ));
        }
        if events.iter().filter(of_this_run).any(|event| {
            matches!(
                action_of(event).as_deref(),
                Some("proposal_created" | "proposal_updated")
            )
        }) {
            return Err(McpError::invalid_request(
                "this run already published its proposal; a new run is required for another revision",
                None,
            ));
        }
        let attempt = events
            .iter()
            .filter(of_this_run)
            .filter(|event| action_of(event).as_deref() == Some("proposal_attempt"))
            .count() as i64
            + 1;
        let mut candidate = if let Some(repair) = &params.repair {
            let previous = events
                .iter()
                .filter(of_this_run)
                .rev()
                .find(|event| action_of(event).as_deref() == Some("proposal_attempt"))
                .and_then(|event| event.payload.get("candidate"))
                .cloned()
                .ok_or_else(|| {
                    McpError::invalid_request(
                        "there is no durable proposal candidate to repair",
                        None,
                    )
                })?;
            let mut candidate: StoredProposalCandidate =
                serde_json::from_value(previous).map_err(|error| {
                    McpError::internal_error(
                        format!("the durable proposal candidate is invalid: {error}"),
                        None,
                    )
                })?;
            let actual_hash = candidate.hash();
            if repair.expected_candidate_hash != actual_hash {
                return Err(McpError::invalid_request(
                    "the proposal candidate changed; reread the latest repair response before patching",
                    None,
                ));
            }
            candidate
                .apply(&repair.patches)
                .map_err(|error| McpError::invalid_request(error, None))?;
            candidate
        } else {
            StoredProposalCandidate {
                slug: params.slug.clone().ok_or_else(|| {
                    McpError::invalid_request("slug is required for a new proposal", None)
                })?,
                title: params.title.clone().ok_or_else(|| {
                    McpError::invalid_request("title is required for a new proposal", None)
                })?,
                intent: params.intent.clone().ok_or_else(|| {
                    McpError::invalid_request("intent is required for a new proposal", None)
                })?,
                proposal: params.proposal.clone().ok_or_else(|| {
                    McpError::invalid_request("proposal is required for a new proposal", None)
                })?,
                design: params.design.clone().ok_or_else(|| {
                    McpError::invalid_request("design is required for a new proposal", None)
                })?,
                tasks: params.tasks.clone().ok_or_else(|| {
                    McpError::invalid_request("tasks is required for a new proposal", None)
                })?,
                specs: params.specs.clone().ok_or_else(|| {
                    McpError::invalid_request("specs is required for a new proposal", None)
                })?,
                repositories: params.repositories.clone(),
                change_class_yaml: params.change_class_yaml.clone().unwrap_or_default(),
            }
        };
        // The scope is part of the candidate, so a repair keeps it. A repair
        // that does want to change it supplies the new list with its patches.
        if !params.repositories.is_empty() {
            candidate.repositories = params.repositories.clone();
        }
        candidate
            .specs
            .sort_by(|left, right| left.capability.cmp(&right.capability));
        if serde_json::to_vec(&candidate).map_or(true, |bytes| bytes.len() > 256 * 1024) {
            return Err(McpError::invalid_request(
                "a proposal candidate may not exceed 256 KiB",
                None,
            ));
        }
        let slug = candidate.slug.trim().to_owned();
        let title = candidate.title.trim().to_owned();
        if title.is_empty() || !spec::is_valid_slug(&slug) || slug.len() > 64 {
            return Err(McpError::invalid_request(
                "title must not be empty and slug must be a safe change name of 1..64 characters",
                None,
            ));
        }
        for file in &candidate.specs {
            if !spec::is_valid_slug(&file.capability) {
                return Err(McpError::invalid_request(
                    format!(
                        "capability {:?} is not a safe path segment",
                        file.capability
                    ),
                    None,
                ));
            }
        }
        // A review follow-up revises the proposal its merge request already carries, so the slug
        // (hence the branch and the merge request) is fixed by that proposal: a rename asked for
        // in the review changes the content, never the name, or the revision lands as a second,
        // disconnected branch and merge request.
        let followed = self.followed_proposal(params.agent_run_id).await?;
        let followed_branch = followed.as_ref().map(|(branch, _, _, _, _)| branch.clone());
        let review_follow_up = followed
            .as_ref()
            .is_some_and(|(_, _, _, review_follow_up, _)| *review_follow_up);
        let amendment = followed
            .as_ref()
            .is_some_and(|(_, _, _, _, amendment)| *amendment);
        if let Some(followed_slug) = followed_branch.as_deref().and_then(|branch| {
            branch.strip_prefix(&format!("agent/proposal/{}/", params.session_id))
        }) && followed_slug != slug
        {
            return Err(McpError::invalid_request(
                format!(
                    "this run revises the proposal {followed_slug:?} of its review; submit with slug {followed_slug:?} (the slug is fixed, a rename requested in the review changes the content, not the name)"
                ),
                None,
            ));
        }
        // An amendment inherits the change's current imported scope when it does not declare a new
        // one. Defaulting it to `[repo_id]` would silently narrow a multi-repository change to the
        // proposal repository and turn a legitimate amendment into scope drift. An explicit list
        // still replaces the scope; expanding it is exactly what the new approval covers.
        if candidate.repositories.is_empty() && amendment {
            let system_id = self
                .system_repositories
                .list_for_repo(repo_id)
                .await
                .map_err(|e| {
                    McpError::internal_error(
                        format!("failed to resolve the repository's System: {e}"),
                        None,
                    )
                })?
                .first()
                .map(|membership| membership.system_id.as_uuid());
            if let Some(system_id) = system_id {
                candidate.repositories = self
                    .spec
                    .change_scope(system_id, &slug)
                    .await
                    .map_err(|e| {
                        McpError::internal_error(
                            format!("failed to read the change's current scope: {e}"),
                            None,
                        )
                    })?
                    .into_iter()
                    .map(|repository| repository.as_uuid())
                    .collect();
            }
        }
        if candidate.repositories.is_empty() {
            candidate.repositories.push(repo_id.as_uuid());
        }
        let candidate_hash = candidate.hash();
        // The version this proposal puts forward: hashes of what the agent wrote. A person approves
        // exactly this pair afterwards; adoption accepts nothing else.
        let (intent_sha, spec_sha) = {
            use sha2::{Digest, Sha256};
            let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
            let intent_sha = hex(&Sha256::digest(candidate.intent.as_bytes()));
            let mut specs: Vec<&ProposalSpecFileParam> = candidate.specs.iter().collect();
            specs.sort_by(|a, b| a.capability.cmp(&b.capability));
            let mut hasher = Sha256::new();
            for file in specs {
                hasher.update(file.capability.as_bytes());
                hasher.update([0]);
                hasher.update(file.content.as_bytes());
                hasher.update([0]);
            }
            (intent_sha, hex(&hasher.finalize()))
        };
        // Ids the platform stands behind, looked up before the synchronous check.
        let specs: Vec<(&str, &str)> = candidate
            .specs
            .iter()
            .map(|file| (file.capability.as_str(), file.content.as_str()))
            .collect();
        let everything = [
            candidate.intent.as_str(),
            candidate.proposal.as_str(),
            candidate.design.as_str(),
            candidate.tasks.as_str(),
            candidate.change_class_yaml.as_str(),
        ]
        .into_iter()
        .chain(specs.iter().map(|(_, content)| *content))
        .collect::<Vec<_>>()
        .join("\n");
        let memberships = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| {
                McpError::internal_error(
                    format!("failed to resolve the repository's System: {e}"),
                    None,
                )
            })?;
        let system_ids: std::collections::BTreeSet<Uuid> = memberships
            .iter()
            .map(|membership| membership.system_id.as_uuid())
            .collect();
        // Requirement ids are checked against the same first membership as before.
        let system_id = memberships
            .first()
            .map(|membership| membership.system_id.as_uuid());
        let mut issued: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut accepted_texts: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        if let Some(system_id) = system_id {
            let candidates = spec::requirement_ids_in(&everything);
            for candidate in candidates.iter().take(200) {
                if self
                    .spec
                    .requirement_id_issued(system_id, candidate)
                    .await
                    .map_err(|e| {
                        McpError::internal_error(
                            format!("failed to check requirement id {candidate}: {e}"),
                            None,
                        )
                    })?
                {
                    issued.insert(candidate.clone());
                }
            }
            // REQ-SDEL-002: a MODIFIED delta that repeats the accepted requirement amends nothing.
            let looked_up: Vec<String> = candidates.iter().take(200).cloned().collect();
            accepted_texts = self
                .spec
                .accepted_requirement_texts(system_id, &looked_up)
                .await
                .map_err(|e| {
                    McpError::internal_error(
                        format!("failed to read the accepted requirement text: {e}"),
                        None,
                    )
                })?;
        }
        // What this run was actually given: the conversation's messages and what its read tools returned.
        let seen_rows: Vec<(String, String)> =
            sqlx::query_as("SELECT kind, reference FROM agent_run_source WHERE agent_run_id = $1")
                .bind(params.agent_run_id)
                .fetch_all(&self.db_pool)
                .await
                .map_err(|e| {
                    McpError::internal_error(format!("failed to read the run's sources: {e}"), None)
                })?;
        let ledger = spec::SourceLedger {
            message_sequences: events
                .iter()
                .filter(|event| event.kind == "message")
                .map(|event| event.sequence)
                .collect(),
            seen: seen_rows
                .into_iter()
                .map(|(kind, reference)| format!("{kind}:{reference}"))
                .collect(),
        };
        let (repository_scope, mut problems) = self
            .proposal_scope(&claims, repo_id, &candidate.repositories, &system_ids)
            .await?;
        let proposal_files = spec::ProposalFiles {
            intent: &candidate.intent,
            proposal: &candidate.proposal,
            design: &candidate.design,
            tasks: &candidate.tasks,
            specs: &specs,
            change: &candidate.change_class_yaml,
        };
        // A scope problem makes the task-binding check meaningless (its
        // subject is the very scope that is wrong); report the scope itself.
        if problems.is_empty() {
            let catalog = spec::RequirementCatalog {
                issued: &|id| issued.contains(id),
                accepted_text: &|id| accepted_texts.get(id).cloned(),
            };
            problems.extend(spec::check_proposal_with_scope(
                &proposal_files,
                &repository_scope,
                &catalog,
            ));
        }
        problems.extend(spec::check_sources(&proposal_files, &ledger));

        // A review follow-up answers every open issue of the merge request it revises: the
        // platform posts the replies and marks the issues addressed with the revision itself.
        let open_remarks = match &followed {
            Some((_, mr_id, _, true, _)) => self.open_review_issues(*mr_id).await?,
            _ => Vec::new(),
        };
        if !review_follow_up && !params.review_replies.is_empty() {
            return Err(McpError::invalid_request(
                "review_replies is only for a run that revises a proposal for a review",
                None,
            ));
        }
        for reply in &params.review_replies {
            if !open_remarks
                .iter()
                .any(|remark| remark.id == reply.comment_id)
            {
                return Err(McpError::invalid_request(
                    format!(
                        "review_replies names comment {}, which is not an open issue of the merge request being revised",
                        reply.comment_id
                    ),
                    None,
                ));
            }
            if reply.reply.trim().is_empty() {
                return Err(McpError::invalid_request(
                    format!("the reply to comment {} is empty", reply.comment_id),
                    None,
                ));
            }
        }
        for remark in &open_remarks {
            if !params
                .review_replies
                .iter()
                .any(|reply| reply.comment_id == remark.id)
            {
                problems.push(spec::ProposalProblem {
                    code: "review_remark_unanswered",
                    subject: remark.id.to_string(),
                    detail: format!("the open review issue {:?} has no entry in review_replies; answer it with what the revision changed, or why it did not", remark.body.chars().take(200).collect::<String>()),
                });
            }
        }

        let actor = claims.subject.clone();
        let record = |client_event_id: String, payload: serde_json::Value| {
            let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
            let actor = actor.clone();
            let session_id = params.session_id;
            async move {
                conversations
                    .append_event(metadata::NewConversationEvent {
                        session_id,
                        client_event_id,
                        kind: "provenance".to_string(),
                        actor_subject: actor,
                        payload,
                    })
                    .await
                    .map_err(Self::map_conversation_error)
            }
        };
        if !problems.is_empty() {
            let listed: Vec<serde_json::Value> = problems.iter().map(|p| serde_json::json!({ "code": p.code, "subject": p.subject, "detail": p.detail })).collect();
            let missing = missing_sources(&problems);
            record(
                format!("propose:{run}:attempt:{attempt}"),
                serde_json::json!({ "action": "proposal_attempt", "agent_run_id": run, "attempt": attempt, "candidate_hash": candidate_hash, "candidate": candidate, "problems": listed, "missing_sources": missing }),
            )
            .await?;
            let out = |outcome: &str| SubmitProposalOutput {
                outcome: outcome.to_owned(),
                attempt,
                problems: problems
                    .iter()
                    .map(|p| ProposalProblemOutput {
                        code: p.code.to_owned(),
                        subject: p.subject.clone(),
                        detail: p.detail.clone(),
                    })
                    .collect(),
                candidate_hash: Some(candidate_hash.clone()),
                missing_sources: missing_sources(&problems),
                branch: None,
                commit: None,
                merge_request_id: None,
                repositories: candidate.repositories.clone(),
            };
            if attempt < 2 {
                return Ok(Json(out("repair")));
            }
            record(
                format!("propose:{run}:invalid"),
                serde_json::json!({ "action": "proposal_invalid", "agent_run_id": run, "attempts": attempt, "problems": listed, "summary": "no proposal was written: the repaired result still failed the platform's check" }),
            )
            .await?;
            if let Err(error) = self
                .agent_runs
                .transition(
                    params.agent_run_id,
                    &claims.subject,
                    AgentRunStatus::Failed,
                    Some("the repaired proposal still failed the platform's check"),
                    Some("proposal_invalid"),
                    &self.usage_report_from_receipts(params.agent_run_id).await,
                )
                .await
            {
                tracing::warn!(%error, run_id = %params.agent_run_id, "could not end the run that submitted an invalid proposal");
            }
            return Ok(Json(out("proposal_invalid")));
        }

        // Valid: the platform, not the agent, writes the branch and opens (or, REQ-AAP-017,
        // revises) the draft MR.
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        let trace = format!(
            "\n\n## Трассировка\nsession: {}\nintent_version: {intent_sha}\nspec_version: {spec_sha}\nauthored: agent-authored\nagent_run: {run}\n",
            params.session_id
        );
        files.push((
            format!("openspec/changes/{slug}/intent.md"),
            format!("{}{trace}", candidate.intent.trim_end()).into_bytes(),
        ));
        files.push((
            format!("openspec/changes/{slug}/proposal.md"),
            candidate.proposal.clone().into_bytes(),
        ));
        files.push((
            format!("openspec/changes/{slug}/design.md"),
            candidate.design.clone().into_bytes(),
        ));
        files.push((
            format!("openspec/changes/{slug}/tasks.md"),
            candidate.tasks.clone().into_bytes(),
        ));
        for file in &candidate.specs {
            files.push((
                format!("openspec/changes/{slug}/specs/{}/spec.md", file.capability),
                file.content.clone().into_bytes(),
            ));
        }
        let scope_repositories: Vec<RepoId> = candidate
            .repositories
            .iter()
            .copied()
            .map(RepoId::new)
            .collect();
        files.push((
            format!("openspec/changes/{slug}/scope.yaml"),
            change_scope_file(&scope_repositories).into_bytes(),
        ));
        if !candidate.change_class_yaml.trim().is_empty() {
            files.push((
                format!("openspec/changes/{slug}/change.yaml"),
                candidate.change_class_yaml.trim_end().as_bytes().to_vec(),
            ));
        }
        let operations: Vec<git::FileOp> = files
            .iter()
            .map(|(path, content)| git::FileOp::Write {
                path: path.clone(),
                mode: git::FileMode::Regular,
                content: content.clone(),
            })
            .collect();
        let branch = if amendment {
            let task_id = self
                .agent_runs
                .get(params.agent_run_id)
                .await
                .map_err(Self::map_agent_run_error)?
                .agent_task_id
                .ok_or_else(|| {
                    McpError::invalid_request(
                        "an amendment proposal run must belong to a task",
                        None,
                    )
                })?;
            format!(
                "agent/proposal/{}/amendments/{slug}/{task_id}",
                params.session_id
            )
        } else {
            format!("agent/proposal/{}/{slug}", params.session_id)
        };
        let branch_ref = format!("refs/heads/{branch}");

        // REQ-AAP-017: the branch name is deterministic in (session_id, slug), so its current
        // tip (if any) is this exact proposal's own prior revision, never another one's.
        let existing_tip = self
            .git_backend
            .list_refs(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?
            .into_iter()
            .find(|r| r.name == branch_ref)
            .map(|r| r.target);

        if let Some((target_branch, target_mr_id, expected_base_sha, _, _)) = &followed {
            let expected_target_branch = format!("agent/proposal/{}/{slug}", params.session_id);
            if target_branch
                != if amendment {
                    &expected_target_branch
                } else {
                    &branch
                }
            {
                return Err(McpError::invalid_request(
                    "the selected proposal belongs to a different session-scoped branch",
                    None,
                ));
            }
            if !amendment
                && let Some(expected_base_sha) = expected_base_sha
                && existing_tip.as_ref().map(common::Oid::as_str)
                    != Some(expected_base_sha.as_str())
            {
                return Err(McpError::invalid_request(
                    "the selected proposal base is stale; reopen the current merge request and request a new revision",
                    None,
                ));
            }
            let target = self
                .merge_requests
                .get(*target_mr_id)
                .await
                .map_err(|error| {
                    McpError::internal_error(
                        format!("failed to read the selected proposal merge request: {error}"),
                        None,
                    )
                })?;
            let expected_status = if amendment {
                MergeRequestStatus::Merged
            } else {
                MergeRequestStatus::Open
            };
            if target.status != expected_status
                || target.source_branch != *target_branch
                || target.source_repo_id != repo_id
            {
                return Err(McpError::invalid_request(
                    "the selected proposal merge request changed state or no longer owns its proposal branch",
                    None,
                ));
            }
        }

        let inherited_ref = events
            .iter()
            .find(|event| {
                event.kind == "provenance"
                    && event.client_event_id == "inherited-source:v1"
                    && action_of(event).as_deref() == Some("inherited_source_pinned")
            })
            .map(|event| {
                event.payload.get("target_ref").and_then(serde_json::Value::as_str)
                    .filter(|reference| reference.starts_with("refs/heads/"))
                    .ok_or_else(|| McpError::invalid_request("invalid pinned inherited proposal target", None))
            })
            .transpose()?;
        let inherited_branch = inherited_ref.and_then(|reference| reference.strip_prefix("refs/heads/"));
        let (parent, existing_merge_request_id) = match &existing_tip {
            None if followed.is_some() && !amendment => {
                return Err(McpError::invalid_request(
                    "the selected proposal branch no longer exists",
                    None,
                ));
            }
            None => (self.resolve_ref(repo_id, inherited_ref.unwrap_or_default()).await?, None),
            Some(tip) => {
                // The deterministic branch ties every revision to the one merge request its
                // first successful submission opened -- found in this same conversation's own
                // history, never guessed from the branch name alone.
                let prior_mr_id = if let Some((_, target_mr_id, _, _, _)) = &followed
                    && !amendment
                {
                    Some(*target_mr_id)
                } else if amendment {
                    sqlx::query_scalar::<_, Uuid>("SELECT id FROM merge_request WHERE source_repo_id = $1 AND source_branch = $2 ORDER BY created_at DESC LIMIT 1")
                        .bind(repo_id.as_uuid()).bind(&branch).fetch_optional(&self.db_pool).await
                        .map_err(|error| McpError::internal_error(format!("failed to recover the amendment merge request: {error}"), None))?
                } else {
                    events
                        .iter()
                        .rev()
                        .find_map(|event| {
                            if !matches!(action_of(event).as_deref(), Some("proposal_created") | Some("proposal_updated")) {
                                return None;
                            }
                            if event.payload.get("branch").and_then(serde_json::Value::as_str) != Some(branch.as_str()) {
                                return None;
                            }
                            event.payload.get("merge_request_id").and_then(serde_json::Value::as_str).and_then(|v| v.parse::<Uuid>().ok())
                        })
                        .ok_or_else(|| McpError::internal_error("the proposal branch already exists, but its merge request could not be found in this conversation's own history", None)).map(Some)?
                };
                if let Some(prior_mr_id) = prior_mr_id {
                    let mr = self.merge_requests.get(prior_mr_id).await.map_err(|e| {
                        McpError::internal_error(
                            format!("failed to read the existing proposal's merge request: {e}"),
                            None,
                        )
                    })?;
                    if mr.status != MergeRequestStatus::Open {
                        return Err(McpError::invalid_request(
                            format!(
                                "the existing proposal's merge request is {:?}, not open; a revision cannot land on it",
                                mr.status
                            ),
                            None,
                        ));
                    }
                    if inherited_branch.is_some_and(|target| mr.target_branch != target) {
                        return Err(McpError::invalid_request(
                            "the existing proposal merge request does not target the pinned inherited line",
                            None,
                        ));
                    }
                    if mr.source_branch != branch || mr.source_repo_id != repo_id {
                        return Err(McpError::invalid_request(
                            "the existing proposal merge request does not own this proposal branch",
                            None,
                        ));
                    }
                }
                (tip.clone(), prior_mr_id)
            }
        };
        let tree = self
            .git_backend
            .write_tree_with_files(repo_id, parent.clone(), &operations)
            .await
            .map_err(|e| {
                McpError::invalid_request(format!("failed to build the proposal tree: {e}"), None)
            })?;
        let signature = git::Signature {
            name: claims.subject.clone(),
            email: format!("{}@platform.invalid", claims.subject),
        };
        let message = if existing_merge_request_id.is_some() {
            format!("proposal revision: {title}")
        } else {
            format!("proposal: {title}")
        };
        let commit = self
            .git_backend
            .create_commit(
                repo_id,
                tree,
                std::slice::from_ref(&parent),
                signature,
                &message,
            )
            .await
            .map_err(|e| {
                McpError::internal_error(format!("failed to create the proposal commit: {e}"), None)
            })?;
        let ref_old = existing_tip.clone().unwrap_or_else(|| {
            common::Oid::new("0".repeat(40)).expect("40 zero characters is valid hex")
        });
        self.git_backend
            .update_ref(repo_id, &branch_ref, ref_old, commit.clone())
            .await
            .map_err(|e| {
                McpError::invalid_request(
                    format!(
                        "failed to {} branch {branch:?}: {e}",
                        if existing_merge_request_id.is_some() {
                            "update"
                        } else {
                            "create"
                        }
                    ),
                    None,
                )
            })?;

        let mr_id = match existing_merge_request_id {
            Some(mr_id) => mr_id,
            None => {
                let description = format!(
                    "Written by agent run {run} from conversation session {}.\n\nIntent SHA: {intent_sha}\nSpec SHA: {spec_sha}",
                    params.session_id
                );
                let meta = ProvenanceMeta {
                    session_id: Self::session_id_header(&parts),
                    repository_change_id: params.repository_change_id,
                    agent_task_id: params.agent_task_id,
                    agent_run_id: Some(params.agent_run_id),
                    commit_sha: Some(commit.to_string()),
                    ..Default::default()
                };
                let mr = self
                    .open_one_merge_request(
                        &claims,
                        kind,
                        "submit_proposal",
                        OpenMergeRequestSpec {
                            repo_id,
                            source_branch: &branch,
                            target_branch: inherited_branch,
                            stacked_on_mr_id: None,
                            title: &title,
                            description: &description,
                            tags: &[],
                            change_intent: None,
                            is_draft: true,
                        },
                        meta,
                    )
                    .await?;
                mr.id
            }
        };
        if review_follow_up {
            let author_kind = match kind {
                auth::pat::TokenKind::Human => metadata::ReviewAuthorKind::Human,
                auth::pat::TokenKind::Agent => metadata::ReviewAuthorKind::Agent,
            };
            for reply in &params.review_replies {
                let attribution = metadata::CommentAttribution {
                    author_kind,
                    grant_id: claims.grant_id,
                    grant_name: claims.grant_name.as_deref(),
                    agent_run_id: claims.agent_scope.agent_run_id,
                };
                let text = reply.reply.trim();
                self.commit_comments
                    .create_comment(
                        Uuid::new_v4(),
                        repo_id,
                        CommentTarget::MergeRequest(mr_id),
                        &claims.subject,
                        text,
                        None,
                        None,
                        None,
                        None,
                        None,
                        Some(attribution),
                        Some(metadata::ReplyTo {
                            parent_id: reply.comment_id,
                            root_id: reply.comment_id,
                        }),
                    )
                    .await
                    .map_err(|e| {
                        McpError::internal_error(
                            format!(
                                "failed to post the reply to review issue {}: {e}",
                                reply.comment_id
                            ),
                            None,
                        )
                    })?;
                self.commit_comments
                    .transition_review_task(
                        repo_id,
                        reply.comment_id,
                        metadata::ReviewTaskState::Addressed,
                        &claims.subject,
                        author_kind,
                        claims.agent_scope.agent_run_id,
                        None,
                        None,
                        Some(text),
                    )
                    .await
                    .map_err(|e| {
                        McpError::internal_error(
                            format!(
                                "failed to mark review issue {} addressed: {e}",
                                reply.comment_id
                            ),
                            None,
                        )
                    })?;
            }
        }
        // The revision is what the review follow-up task asked for. Left open, the task would keep
        // the next review of this merge request from creating a follow-up of its own. A failure
        // here must not undo a revision that has landed.
        if review_follow_up {
            let task_id: Option<Uuid> = self
                .agent_runs
                .get(params.agent_run_id)
                .await
                .ok()
                .and_then(|run| run.agent_task_id);
            if let Some(task_id) = task_id {
                match self.agent_tasks.get(task_id).await {
                    Ok(task) if task.status == AgentTaskStatus::InProgress => match task
                        .claimed_by
                        .as_deref()
                    {
                        Some(claimant) => {
                            match self.agent_tasks.complete(task_id, claimant).await {
                                Ok(done) => {
                                    self.publish_task_status_changed(&done, task.status.as_str())
                                        .await
                                }
                                Err(error) => {
                                    tracing::warn!(%error, %task_id, "could not close the review follow-up task after its revision landed")
                                }
                            }
                        }
                        None => {
                            tracing::warn!(%task_id, "the review follow-up task has no claimant to close it")
                        }
                    },
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(%error, %task_id, "could not read the review follow-up task after its revision landed")
                    }
                }
            }
        }
        // The session now names the version this proposal put forward, unapproved -- a
        // revision's different content hashes to a different (intent_sha, spec_sha) pair, so
        // REQ-AAP-006's approval invalidation falls out of this alone: the prior approval row
        // stays keyed to the old pair and simply does not cover the new one.
        conversations
            .propose_version(params.session_id, &intent_sha, &spec_sha)
            .await
            .map_err(Self::map_conversation_error)?;
        let action = if existing_merge_request_id.is_some() {
            "proposal_updated"
        } else {
            "proposal_created"
        };
        record(
            params.client_event_id.clone(),
            serde_json::json!({
                "action": action, "authored": "agent-authored", "agent_run_id": run, "session_id": params.session_id,
                "attempt": attempt,
                "branch": branch, "change_slug": slug, "commit": commit.to_string(), "merge_request_id": mr_id, "intent_sha": intent_sha, "spec_sha": spec_sha,
                "repositories": candidate.repositories.clone(),
                "artifact_paths": files.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                "sources": ledger.seen.iter().collect::<Vec<_>>(),
            }),
        )
        .await?;
        let outcome = if existing_merge_request_id.is_some() {
            "updated"
        } else {
            "created"
        };
        Ok(Json(SubmitProposalOutput {
            outcome: outcome.into(),
            attempt,
            problems: Vec::new(),
            candidate_hash: None,
            missing_sources: Vec::new(),
            branch: Some(branch),
            commit: Some(commit.to_string()),
            merge_request_id: Some(mr_id),
            repositories: candidate.repositories.clone(),
        }))
    }

    pub(crate) async fn request_proposal_input_impl(
        &self,
        params: RequestProposalInputParams,
        parts: http::request::Parts,
    ) -> Result<Json<RequestProposalInputOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(
            &parts,
            &claims,
            kind,
            ToolCall {
                repo_id,
                action: Action::Write,
                tool: "request_proposal_input",
                path: None,
                resource_ref: "",
            },
        )
        .await?;
        // The run named in the parameters is what lets a caller into a conversation it does not own, and what a replay answers for: the grant
        // must be bound to it before either is consulted. Only the binding is checked here -- a replay of the request of a run that has ended is
        // still answered, so the full run check stays below, where a new request is written.
        Self::validate_bound_run(claims.agent_scope.agent_run_id, params.agent_run_id)?;
        let session = self
            .visible_conversation(
                &claims,
                repo_id,
                params.session_id,
                Some(params.agent_run_id),
            )
            .await?;
        if session.subject != claims.subject
            && !self
                .run_carries_proposal_request(params.agent_run_id, params.session_id)
                .await?
        {
            return Err(McpError::invalid_request(
                "conversation session belongs to another subject, and this run carries no proposal request for it",
                None,
            ));
        }
        let questions: Vec<String> = params
            .questions
            .iter()
            .map(|q| q.trim().to_owned())
            .filter(|q| !q.is_empty())
            .collect();
        if params.client_event_id.trim().is_empty()
            || questions.is_empty()
            || questions.len() > 5
            || questions.iter().any(|q| q.chars().count() > 500)
        {
            return Err(McpError::invalid_request(
                "client_event_id and 1..5 questions of at most 500 characters each are required",
                None,
            ));
        }
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let events = conversations
            .list_events(params.session_id, 0, 500)
            .await
            .map_err(Self::map_conversation_error)?;
        let run = params.agent_run_id.to_string();
        let action_of = |event: &metadata::ConversationEvent| {
            event
                .payload
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        if let Some(existing) = events
            .iter()
            .find(|event| event.client_event_id == params.client_event_id)
        {
            if action_of(existing).as_deref() == Some("proposal_input_needed")
                && existing
                    .payload
                    .get("agent_run_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(run.as_str())
            {
                self.block_proposal_task_for_input(
                    repo_id,
                    params.session_id,
                    params.agent_run_id,
                    &claims.subject,
                )
                .await?;
                return Ok(Json(RequestProposalInputOutput {
                    event_id: existing.id,
                    run_outcome: "needs_input".into(),
                }));
            }
            return Err(McpError::invalid_request(
                "client_event_id was already used for another event",
                None,
            ));
        }
        self.validate_agent_run(
            repo_id,
            Some(params.agent_run_id),
            &claims.subject,
            claims.agent_scope.agent_run_id,
        )
        .await?;
        let ended_or_done = events.iter().any(|event| {
            event.kind == "provenance"
                && event
                    .payload
                    .get("agent_run_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(run.as_str())
                && matches!(
                    action_of(event).as_deref(),
                    Some("proposal_invalid" | "proposal_input_needed" | "proposal_created")
                )
        });
        if ended_or_done {
            return Err(McpError::invalid_request(
                "this run has already ended or written its proposal",
                None,
            ));
        }
        let (event, _) = conversations
            .append_event(metadata::NewConversationEvent {
                session_id: params.session_id,
                client_event_id: params.client_event_id.clone(),
                kind: "request".to_string(),
                actor_subject: claims.subject.clone(),
                payload: serde_json::json!({ "action": "proposal_input_needed", "agent_run_id": run, "questions": questions }),
            })
            .await
            .map_err(Self::map_conversation_error)?;
        // The run's own mark, so a run that asked cannot go on to submit a proposal.
        conversations
            .append_event(metadata::NewConversationEvent {
                session_id: params.session_id,
                client_event_id: format!("propose:{run}:input-needed"),
                kind: "provenance".to_string(),
                actor_subject: claims.subject.clone(),
                payload: serde_json::json!({ "action": "proposal_input_needed", "agent_run_id": run, "request_event_id": event.id }),
            })
            .await
            .map_err(Self::map_conversation_error)?;
        // Release the proposal task's active claim as a blocked task while a person supplies
        // the missing scope. The event is durable first; a retry repairs this transition
        // through the idempotent branch above if this write fails.
        self.block_proposal_task_for_input(
            repo_id,
            params.session_id,
            params.agent_run_id,
            &claims.subject,
        )
        .await?;
        // A run that never reported `running` (the worker did, a test may not) goes through it:
        // `created` cannot complete.
        if let Ok(run) = self.agent_runs.get(params.agent_run_id).await
            && run.status == AgentRunStatus::Created
            && let Err(error) = self
                .agent_runs
                .transition(
                    params.agent_run_id,
                    &claims.subject,
                    AgentRunStatus::Running,
                    None,
                    None,
                    &metadata::AgentRunUsageReport::default(),
                )
                .await
        {
            tracing::warn!(%error, run_id = %params.agent_run_id, "could not start the run that asked for input");
        }
        if let Err(error) = self
            .agent_runs
            .transition(params.agent_run_id, &claims.subject, AgentRunStatus::Completed, Some("the conversation does not say enough to write a proposal; the questions are in it"), Some("needs_input"), &metadata::AgentRunUsageReport::default())
            .await
        {
            tracing::warn!(%error, run_id = %params.agent_run_id, "could not end the run that asked for input");
        }
        Ok(Json(RequestProposalInputOutput {
            event_id: event.id,
            run_outcome: "needs_input".into(),
        }))
    }
}
