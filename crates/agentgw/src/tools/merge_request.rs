//! The bodies of the tools about merge requests, reviews and diffs, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    async fn validate_change_merge_target(
        &self,
        repo_id: RepoId,
        repository_change_id: Uuid,
        target_branch: &str,
        parent_mr_id: Option<Uuid>,
    ) -> Result<(), McpError> {
        type Target = (String, Option<String>, Option<Uuid>, Option<Uuid>, Option<String>, Option<bool>);
        let target: Option<Target> = sqlx::query_as(
            "SELECT change_row.kind, snapshot.target_ref, snapshot.binding_generation_id, current_binding.id, current_binding.continuity, (source_line.line_key = 'legacy' AND change.historical_target_state = 'CONFIRMED' AND change.active_target_line_id IS NULL) \
             FROM repository_change change_row \
             LEFT JOIN spec_change change ON change.id = change_row.spec_change_id \
             LEFT JOIN system_line source_line ON source_line.id = change.line_id \
             LEFT JOIN spec_change_snapshot snapshot ON snapshot.spec_change_id = change.id AND snapshot.repo_id = change_row.repo_id \
             LEFT JOIN system_line_binding_generation pinned ON pinned.id = snapshot.binding_generation_id \
             LEFT JOIN system_line_binding_generation current_binding ON current_binding.line_id = pinned.line_id AND current_binding.repo_id = pinned.repo_id AND current_binding.is_current \
             WHERE change_row.id = $1 AND change_row.repo_id = $2",
        )
        .bind(repository_change_id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to resolve the merge request's pinned target: {error}"), None))?;
        if matches!(&target, Some((kind, ..)) if kind != "spec") {
            return Ok(());
        }
        let Some((_, target_ref, snapshot_generation, current_generation, continuity, legacy_compatible)) = target else {
            return Err(McpError::invalid_request("a spec-linked merge request requires an immutable target snapshot", None));
        };
        let target_ref = match (target_ref, snapshot_generation, continuity) {
            (Some(target_ref), Some(snapshot_generation), Some(continuity)) => {
                if current_generation != Some(snapshot_generation) || continuity != "CONTINUOUS" {
                    return Err(McpError::invalid_request(format!("the pinned target {target_ref:?} no longer has continuous binding; confirm the target before opening a merge request"), None));
                }
                target_ref
            }
            (None, None, None) if legacy_compatible == Some(true) => {
                let branch = self.git_backend.resolve_head(repo_id).await
                    .map_err(|error| McpError::internal_error(format!("failed to resolve default branch: {error}"), None))?
                    .ok_or_else(|| McpError::invalid_request("repository has no default branch", None))?;
                format!("refs/heads/{}", branch.trim_start_matches("refs/heads/"))
            }
            _ => return Err(McpError::invalid_request("a spec-linked merge request requires an immutable target snapshot", None)),
        };
        let expected_branch = target_ref.strip_prefix("refs/heads/").ok_or_else(|| McpError::internal_error("snapshot target is not a branch ref", None))?;
        if parent_mr_id.is_none() && target_branch != expected_branch {
            return Err(McpError::invalid_request(format!("merge request target {target_branch:?} does not match the change's pinned target {target_ref:?}"), None));
        }
        let mut next = parent_mr_id;
        let mut seen = std::collections::HashSet::new();
        while let Some(mr_id) = next {
            if !seen.insert(mr_id) {
                return Err(McpError::invalid_request("stacked merge request chain contains a cycle", None));
            }
            let parent = self.merge_requests.get(mr_id).await.map_err(|error| McpError::internal_error(format!("failed to inspect stacked merge request {mr_id}: {error}"), None))?;
            if parent.source_repo_id != repo_id || parent.target_repo_id != repo_id {
                return Err(McpError::invalid_request("stacked merge request chain leaves the change's repository", None));
            }
            match parent.stacked_on_mr_id {
                Some(parent_id) => next = Some(parent_id),
                None => {
                    if parent.target_branch != expected_branch {
                        return Err(McpError::invalid_request(format!("stacked merge request chain ends at {:?}, but this change is pinned to {target_ref:?}", parent.target_branch), None));
                    }
                    next = None;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn open_merge_request_impl(&self, params: OpenMergeRequestParams, parts: http::request::Parts) -> Result<Json<OpenMergeRequestOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Read, "open_merge_request", None).await?;

        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;

        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "open_merge_request", &[], false, false, false).await?;
        }

        self.validate_artifact_trace(repo_id, params.repository_change_id, params.agent_task_id).await?;

        if params.title.is_empty() {
            return Err(McpError::invalid_request("title must not be empty", None));
        }
        let meta = ProvenanceMeta {
            model_id: params.model_id.clone(),
            session_id: Self::session_id_header(&parts),
            prompt_hash: params.prompt_hash.clone(),
            repository_change_id: params.repository_change_id,
            agent_task_id: params.agent_task_id,
            agent_run_id: params.agent_run_id,
            ..Default::default()
        };
        let mr = self
            .open_one_merge_request(
                &claims,
                kind,
                "open_merge_request",
                OpenMergeRequestSpec {
                    repo_id,
                    source_branch: &params.source_branch,
                    target_branch: (!params.target_branch.is_empty()).then_some(params.target_branch.as_str()),
                    stacked_on_mr_id: params.stacked_on_mr_id,
                    title: &params.title,
                    description: &params.description,
                    tags: &params.tags,
                    is_draft: params.is_draft,
                },
                meta,
            )
            .await?;

        Ok(Json(OpenMergeRequestOutput { id: mr.id, is_draft: mr.is_draft }))
    }

    pub(crate) async fn update_merge_request_tags_impl(
        &self,
        params: UpdateMergeRequestTagsParams,
        parts: http::request::Parts,
    ) -> Result<Json<MergeRequestDetail>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        let action = "update_merge_request_tags";
        self.authorize_tool(&claims, repo_id, Action::Write, action, None).await?;
        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(run_id) = params.agent_run_id {
            self.enforce_run_policy(run_id, &claims.subject, action, &[], false, false, false).await?;
        }
        self.validate_artifact_trace(repo_id, params.repository_change_id, params.agent_task_id).await?;
        let trace_policy_source = self.enforce_agent_write_trace(repo_id, kind, params.agent_run_id, params.repository_change_id, params.agent_task_id).await?;
        self.owned_mr(repo_id, params.mr_id).await?;
        let mr = self.merge_requests.update_fields_with_tags(params.mr_id, None, None, Some(&params.tags)).await.map_err(|e| match e {
            common::Error::NotFound(msg) | common::Error::Conflict(msg) => McpError::invalid_request(msg, None),
            e => McpError::internal_error(format!("failed to update merge request tags: {e}"), None),
        })?;
        let mr_id = mr.id.to_string();
        let meta = ProvenanceMeta {
            session_id: Self::session_id_header(&parts),
            agent_run_id: params.agent_run_id,
            repository_change_id: params.repository_change_id,
            agent_task_id: params.agent_task_id,
            trace_policy_source,
            ..Default::default()
        };
        self.record_provenance(repo_id, &claims.subject, kind, action, &mr_id, None, &meta).await;
        self.record_feedback_event(
            repo_id,
            "merge-request-updated",
            &mr_id,
            serde_json::json!({ "mr_id": mr_id, "repo_id": params.repo_id, "status": mr.status.as_str() }),
        ).await;
        Ok(Json(MergeRequestDetail::from(mr)))
    }

    /// Reads the current repository's OpenSpec change inputs for the
    /// `review-requested` event. The context is built from the same
    /// projection as REST; a missing provenance link is returned as JSON
    /// `null`, never as an invented or partial pack.
    pub(crate) async fn review_requested_context(&self, mr_id: Uuid, repo_id: RepoId) -> Option<serde_json::Value> {
        type ChangeRow = (Uuid, Uuid, Uuid, String, Option<String>);
        let (system_id, spec_change_id, repository_change_id, change_slug, change_title): ChangeRow = sqlx::query_as(
            "SELECT sc.system_id, sc.id, rc.id, sc.slug, sc.title              FROM agent_provenance ap              JOIN repository_change rc ON rc.id = ap.repository_change_id              JOIN spec_change sc ON sc.id = rc.spec_change_id              WHERE ap.merge_request_id = $1 AND rc.repo_id = $2              ORDER BY ap.created_at DESC LIMIT 1",
        )
        .bind(mr_id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .ok()
        .flatten()?;

        type RequirementRow = (String, String, String, String, String);
        let requirements: Vec<RequirementRow> = sqlx::query_as(
            "SELECT capability_key, requirement_key, operation, name, text              FROM spec_change_delta WHERE spec_change_id = $1 ORDER BY position",
        )
        .bind(spec_change_id)
        .fetch_all(&self.db_pool)
        .await
        .ok()?;

        type TaskRow = (Uuid, Option<String>, Option<String>, String, bool);
        let tasks: Vec<TaskRow> = sqlx::query_as(
            "SELECT t.id, t.section, t.number, t.text, COALESCE(at_done.all_done, false)              FROM spec_change_task t              LEFT JOIN (                  SELECT spec_change_task_id, bool_and(status = 'done') AS all_done                  FROM agent_task WHERE spec_change_task_id IS NOT NULL                  GROUP BY spec_change_task_id              ) at_done ON at_done.spec_change_task_id = t.id              WHERE t.spec_change_id = $1 ORDER BY t.position",
        )
        .bind(spec_change_id)
        .fetch_all(&self.db_pool)
        .await
        .ok()?;

        Some(serde_json::json!({
            "system_id": system_id.to_string(),
            "spec_change_id": spec_change_id.to_string(),
            "repository_change_id": repository_change_id.to_string(),
            "change_slug": change_slug,
            "change_title": change_title,
            "requirements": requirements.into_iter().map(|(capability_key, requirement_key, operation, name, text)| serde_json::json!({
                "capability_key": capability_key,
                "requirement_key": requirement_key,
                "operation": operation,
                "name": name,
                "text": text,
            })).collect::<Vec<_>>(),
            "tasks": tasks.into_iter().map(|(id, section, number, text, done)| serde_json::json!({
                "id": id.to_string(),
                "section": section,
                "number": number,
                "text": text,
                "done": done,
            })).collect::<Vec<_>>(),
        }))
    }

    pub(crate) async fn mark_ready_impl(&self, params: MarkReadyParams, parts: http::request::Parts) -> Result<Json<MarkReadyOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "mark_ready", None).await?;

        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "mark_ready", &[], false, false, false).await?;
        }
        self.validate_artifact_trace(repo_id, params.repository_change_id, params.agent_task_id).await?;

        self.owned_mr(repo_id, params.mr_id).await?;

        // `MergeRequestRepository::mark_ready`'s own `Conflict` on a
        // repeat call (not open, or already not a draft) is deliberate --
        // the event below must not publish on a refused call, the same
        // rule REST's own `mark_ready` already follows.
        let mr = self.merge_requests.mark_ready(params.mr_id).await.map_err(|e| match e {
            common::Error::NotFound(msg) => McpError::invalid_request(msg, None),
            common::Error::Conflict(msg) => McpError::invalid_request(msg, None),
            e => McpError::internal_error(format!("failed to mark merge request ready: {e}"), None),
        })?;

        let meta = ProvenanceMeta { session_id: Self::session_id_header(&parts), agent_run_id: params.agent_run_id, ..Default::default() };
        self.record_provenance(repo_id, &claims.subject, kind, "mark_ready", &mr.id.to_string(), None, &meta).await;

        // Independently, not instead of each other -- the same
        // "merge-request-updated" a human's own mark_ready already
        // publishes (`apps/server::merge_requests::publish_mr_updated`),
        // plus the new, narrow "review-requested" (design.md, Развилка 8).
        self.record_feedback_event(
            repo_id,
            "merge-request-updated",
            &mr.id.to_string(),
            serde_json::json!({ "mr_id": mr.id.to_string(), "repo_id": repo_id.as_uuid().to_string(), "status": mr.status.as_str() }),
        )
        .await;
        self.record_feedback_event(
            repo_id,
            "review-requested",
            &mr.id.to_string(),
            serde_json::json!({
                "mr_id": mr.id.to_string(),
                "repo_id": repo_id.as_uuid().to_string(),
                "title": mr.title,
                "source_branch": mr.source_branch,
                "target_branch": mr.target_branch,
                "author_subject": mr.author_subject,
                "occurred_at": mr.updated_at.to_rfc3339(),
                "context": self.review_requested_context(mr.id, repo_id).await,
            }),
        )
        .await;

        Ok(Json(MarkReadyOutput { id: mr.id, is_draft: mr.is_draft }))
    }

    /// Opens one repository's merge request: target-branch derivation, the
    /// real branch-existence check, the `merge_request` insert, the outbox
    /// event and the provenance record.
    ///
    /// **Shared deliberately between `open_merge_request` and
    /// `open_change_set` rather than duplicated.** A second copy is exactly
    /// how a guard added to one path silently goes missing from the other,
    /// and an agent able to reach the weaker path would have bypassed it --
    /// the set path must never be a way around the single-repository path's
    /// own checks.
    pub(crate) async fn open_one_merge_request(
        &self,
        claims: &Claims,
        kind: auth::pat::TokenKind,
        tool: &str,
        spec: OpenMergeRequestSpec<'_>,
        mut meta: ProvenanceMeta,
    ) -> Result<MergeRequest, McpError> {
        let repo_id = spec.repo_id;

        // Both `open_merge_request` and `open_change_set` land here -- the
        // trace requirement is enforced on the shared path so the set
        // route can never be a way around it (REQ-AGENT-SDD-035).
        meta.trace_policy_source = self
            .enforce_agent_write_trace(repo_id, kind, meta.agent_run_id, meta.repository_change_id, meta.agent_task_id)
            .await?;

        let target_branch = if let Some(parent_id) = spec.stacked_on_mr_id {
            let parent = self.owned_mr(repo_id, parent_id).await?;
            if parent.status != MergeRequestStatus::Open {
                return Err(McpError::invalid_request(format!("cannot stack on merge request {parent_id}: not open (status: {})", parent.status.as_str()), None));
            }
            parent.source_branch
        } else if let Some(branch) = spec.target_branch {
            branch.to_string()
        } else {
            match self.git_backend.resolve_head(repo_id).await {
                Ok(Some(branch)) => branch,
                Ok(None) => return Err(McpError::invalid_request("this repository has no commits yet (HEAD is unborn)", None)),
                Err(e) => return Err(McpError::internal_error(format!("failed to resolve HEAD: {e}"), None)),
            }
        };
        if let Some(repository_change_id) = meta.repository_change_id {
            self.validate_change_merge_target(repo_id, repository_change_id, &target_branch, spec.stacked_on_mr_id).await?;
        }
        if spec.source_branch == target_branch {
            return Err(McpError::invalid_request("source and target cannot be the same branch", None));
        }
        // Same real existence check the REST route makes (`resolve_branch_tip`)
        // -- an MR referencing a branch that doesn't actually exist is a
        // caller mistake worth rejecting now, not a broken MR discovered later.
        let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
        let mut source_branch_sha: Option<String> = None;
        for (label, branch) in [("source_branch", spec.source_branch), ("target_branch", target_branch.as_str())] {
            let ref_name = format!("refs/heads/{branch}");
            let Some(found) = refs.iter().find(|r| r.name == ref_name) else {
                return Err(McpError::invalid_request(format!("{label} {branch:?} does not exist in this repository"), None));
            };
            if label == "source_branch" {
                source_branch_sha = Some(found.target.to_string());
            }
        }

        let mr = self
            .merge_requests
            .create_with_tags(
                Uuid::new_v4(),
                repo_id,
                &target_branch,
                repo_id,
                spec.source_branch,
                spec.title,
                spec.description,
                &claims.subject,
                spec.is_draft,
                spec.stacked_on_mr_id,
                spec.tags,
            )
            .await
            .map_err(|e| McpError::internal_error(format!("failed to open the merge request: {e}"), None))?;

        // The MCP path owns the metadata insert directly, so it must also
        // publish the same outbox event as the REST route. Without this row
        // the semantic-MR indexer (and any future notification consumer)
        // would never learn about an MR opened by an agent. This is kept
        // best-effort for the same reason as the REST publisher: the MR has
        // already been created and an outbox failure must not make a caller
        // retry an operation that could create a duplicate MR.
        let opened_event = serde_json::json!({
            "mr_id": mr.id.to_string(),
            "target_repo_id": mr.target_repo_id.to_string(),
            "target_branch": mr.target_branch,
            "source_repo_id": mr.source_repo_id.to_string(),
            "source_branch": mr.source_branch,
        });
        if let Err(e) = sqlx::query("INSERT INTO outbox (repo_id, topic, event_key, payload) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid())
            .bind("merge-request-opened")
            .bind(mr.id.to_string())
            .bind(opened_event)
            .execute(&self.db_pool)
            .await
        {
            tracing::error!(error = %e, mr_id = %mr.id, "agent opened merge request but failed to record its outbox event");
        }

        // Same fix as the REST route's own `mark_source_branch_dirty_for_conformance`
        // (`apps/server/src/merge_requests.rs`) -- opening an MR is a real
        // "audience" moment for `architecture/conformance` worth checking
        // even though it emits no new `RepositoryUpdated` push event of its
        // own. Found live: this MCP path (the platform's actual primary
        // one) never called this at all, so an agent-opened MR sat with no
        // check-run and stayed gate-blocked forever, indistinguishable from
        // a real failure. Best-effort, same reasoning as the REST route: the
        // MR is already committed, and a failure here must not fail this
        // call -- a future push or retry still has a path to resolve it.
        if let Some(source_sha) = source_branch_sha {
            match self.impact_analysis.architecture.get_model(repo_id).await {
                Ok(None) => {} // not a bound repo -- nothing to check
                Ok(Some(_)) => {
                    if let Err(e) = metadata::architecture_conformance::mark_dirty(&self.db_pool, repo_id, spec.source_branch, &source_sha).await {
                        tracing::error!(error = %e, repo_id = %repo_id, branch = %spec.source_branch, "failed to mark newly-opened MR's source branch dirty for architecture conformance");
                    }
                }
                Err(e) => tracing::error!(error = %e, repo_id = %repo_id, "failed to check whether repo is bound to an architecture model while opening a merge request over MCP"),
            }
        }

        meta.merge_request_id = Some(mr.id);
        self.record_provenance(repo_id, &claims.subject, kind, tool, &mr.id.to_string(), None, &meta).await;

        Ok(mr)
    }

    pub(crate) async fn get_merge_request_impl(&self, params: GetMergeRequestParams, parts: http::request::Parts) -> Result<Json<MergeRequestDetail>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_merge_request", path: None, resource_ref: "" }).await?;
        let mr = self.owned_mr(repo_id, params.mr_id).await?;
        let mergeability = self.evaluate_mergeability(&mr).await?;
        let mut detail = MergeRequestDetail::from(mr);
        detail.mergeability = Some(mergeability);
        Ok(Json(detail))
    }

    pub(crate) async fn get_merge_request_feedback_impl(&self, params: GetMergeRequestFeedbackParams, parts: http::request::Parts) -> Result<Json<GetMergeRequestFeedbackOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(
            &claims,
            repo_id,
            Action::Read,
            "get_merge_request_feedback",
            None,
        )
        .await?;
        let mr = self.owned_mr(repo_id, params.mr_id).await?;
        if self
            .authorizer
            .enforce(&claims, Resource::Repository(mr.source_repo_id), Action::Read)
            .await
            .is_err()
        {
            return Err(McpError::invalid_request(
                "the merge request source repository is not readable",
                None,
            ));
        }

        let source_tip = self
            .resolve_ref(mr.source_repo_id, &mr.source_branch)
            .await?;
        let checks = self
            .check_runs
            .list_check_runs(mr.source_repo_id, &source_tip)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read merge request checks: {error}"), None)
            })?;
        let reviews = self
            .mr_reviews
            .list_reviews(mr.id)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read merge request reviews: {error}"), None)
            })?;
        let comments = self
            .commit_comments
            .list_comments(mr.source_repo_id, &source_tip)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read source-tip comments: {error}"), None)
            })?;

        let stacked_on = match mr.stacked_on_mr_id {
            Some(parent_id) => Some(MergeRequestDetail::from(self.owned_mr(repo_id, parent_id).await?)),
            None => None,
        };
        let children = self
            .merge_requests
            .list_children(mr.id)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read stacked merge requests: {error}"), None)
            })?
            .into_iter()
            .filter(|child| child.target_repo_id == repo_id)
            .map(MergeRequestDetail::from)
            .collect::<Vec<_>>();

        let (check_state, mut blockers) = feedback_check_state(&checks, chrono::Utc::now());
        if mr.status != MergeRequestStatus::Open {
            blockers.push(format!("merge request is not open (status: {})", mr.status.as_str()));
        }
        if mr.is_draft {
            blockers.push("merge request is still a draft".to_string());
        }

        let rules = self
            .branch_protection
            .list_effective_rules(mr.target_repo_id)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read effective branch protection: {error}"), None)
            })?;
        let matched_rule = metadata::matching_rule(
            &rules,
            &format!("refs/heads/{}", mr.target_branch),
        );
        let required_approvals = matched_rule.map(|rule| rule.required_approvals).unwrap_or(0);
        let required_human_approvals = matched_rule
            .map(|rule| rule.required_human_approvals)
            .unwrap_or(0);
        let approved_approvals = reviews
            .iter()
            .filter(|review| review.state == ReviewState::Approved)
            .count() as i32;
        let approved_human_approvals = reviews
            .iter()
            .filter(|review| {
                review.state == ReviewState::Approved && review.author_kind.as_str() == "human"
            })
            .count() as i32;
        if approved_approvals < required_approvals {
            blockers.push(format!(
                "required approvals are not yet satisfied ({approved_approvals}/{required_approvals})"
            ));
        }
        if approved_human_approvals < required_human_approvals {
            blockers.push(format!(
                "required human approvals are not yet satisfied ({approved_human_approvals}/{required_human_approvals})"
            ));
        }

        // REQ-CR-001/004/005/006: the real, live-computed status --
        // replaces the former "not_evaluated_until_merge" placeholder now
        // that evaluate_mergeability exists, and its own blockers join
        // the same list the approval/check blockers already build so
        // `allowed` reflects the complete picture. Computed once, reused
        // for the flat gate summary and mr's own nested field, rather
        // than a second `merge_trees` call for the same fact.
        let mergeability = self.evaluate_mergeability(&mr).await?;
        let merge_conflict_check = mergeability.status;
        match mergeability.status {
            "CONFLICT" => blockers.push(format!("merge conflict in: {}", mergeability.conflicting_paths.join(", "))),
            _ => {
                if let Some(blocked_by_base) = &mergeability.blocked_by_base {
                    blockers.push(format!("blocked: base merge request {} is not merged (status: {})", blocked_by_base.merge_request_id, blocked_by_base.status));
                }
            }
        }
        let mut mr_detail = MergeRequestDetail::from(mr);
        mr_detail.mergeability = Some(mergeability);

        Ok(Json(GetMergeRequestFeedbackOutput {
            mr: mr_detail,
            source_tip: source_tip.to_string(),
            stacked_on,
            children,
            reviews: reviews.into_iter().map(MrReviewDetail::from).collect(),
            comments: comments.into_iter().map(CommitCommentSummary::from).collect(),
            checks: checks.into_iter().map(CheckRunSummary::from).collect(),
            merge_gate: MergeGateFeedback {
                allowed: blockers.is_empty(),
                blockers,
                check_state: check_state.to_string(),
                required_approvals,
                approved_approvals,
                required_human_approvals,
                approved_human_approvals,
                merge_conflict_check,
            },
        }))
    }

    pub(crate) async fn list_mr_reviews_impl(&self, params: ListMrReviewsParams, parts: http::request::Parts) -> Result<Json<ListMrReviewsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_mr_reviews", path: None, resource_ref: "" }).await?;
        self.owned_mr(repo_id, params.mr_id).await?;
        let reviews = self.mr_reviews.list_reviews(params.mr_id).await.map_err(|e| McpError::internal_error(format!("failed to list reviews: {e}"), None))?;
        Ok(Json(ListMrReviewsOutput { reviews: reviews.into_iter().map(MrReviewDetail::from).collect() }))
    }

    pub(crate) async fn submit_review_impl(&self, params: SubmitReviewParams, parts: http::request::Parts) -> Result<Json<MrReviewDetail>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Read, "submit_review", None).await?;
        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "submit_review", &[], false, false, false).await?;
        }
        let mr = self.owned_mr(repo_id, params.mr_id).await?;
        // Same reasoning as REST's own `submit_review` guard: a review
        // only means something while the MR is still open for it.
        if mr.status != MergeRequestStatus::Open {
            return Err(McpError::invalid_request(format!("merge request {} is not open", params.mr_id), None));
        }
        let review_state = ReviewState::parse(&params.state)
            .map_err(|_| McpError::invalid_request(format!("unknown review state {:?} (expected approved or changes_requested)", params.state), None))?;
        let author_kind = match kind {
            auth::pat::TokenKind::Human => metadata::ReviewAuthorKind::Human,
            auth::pat::TokenKind::Agent => metadata::ReviewAuthorKind::Agent,
        };
        // evidence-producers REQ-EVP-002: the decision is also a statement about the head the merge request has now. A head that cannot be
        // read leaves the decision without one, and that is logged: the review itself must not depend on it.
        let head = match self.resolve_branch_tip(mr.source_repo_id, &mr.source_branch).await {
            Ok(tip) => Some(tip),
            Err(error) => { tracing::error!(%error, mr_id = %params.mr_id, "review submitted without a head commit to make a statement about"); None }
        };
        let review = self
            .mr_reviews
            .submit_review(Uuid::new_v4(), params.mr_id, &claims.subject, review_state, author_kind, head.as_ref().map(|tip| tip.as_str()))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to submit review: {e}"), None))?;

        let meta = ProvenanceMeta { model_id: params.model_id.clone(), session_id: Self::session_id_header(&parts), prompt_hash: params.prompt_hash.clone(), agent_run_id: params.agent_run_id, ..Default::default() };
        self.record_provenance(repo_id, &claims.subject, kind, "submit_review", &review.id.to_string(), None, &meta).await;
        let payload = serde_json::json!({
            "mr_id": params.mr_id.to_string(),
            "repo_id": repo_id.to_string(),
            "reviewer_subject": claims.subject,
            "state": review.state.as_str(),
            "agent_run_id": params.agent_run_id.map(|id| id.to_string()),
        });
        self.record_feedback_event(repo_id, "review-submitted", &review.id.to_string(), payload).await;
        if review.state.as_str() == "changes_requested" {
            self.create_review_follow_up_task(&mr).await?;
        }

        Ok(Json(MrReviewDetail::from(review)))
    }

    /// CAG task 3.2 (REQ-CAG-006, design D7): the substantive human authorization for one
    /// removed/downgraded accepted required scenario. The row binds the exact pinned
    /// candidate head, the canonical scenario id, the operation and the rationale — the
    /// facts a plain MR approval never carries — so a moved head invalidates the grant.
    pub(crate) async fn authorize_required_scenario_impl(
        &self,
        params: AuthorizeRequiredScenarioParams,
        parts: http::request::Parts,
    ) -> Result<Json<RequiredScenarioAuthorizationOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if kind != auth::pat::TokenKind::Human {
            return Err(McpError::invalid_request(
                "only a human credential may authorize removing or downgrading an accepted required scenario (REQ-CAG-006)",
                None,
            ));
        }
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "authorize_required_scenario", None).await?;
        let mr = self.owned_mr(repo_id, params.mr_id).await?;
        if mr.status != MergeRequestStatus::Open {
            return Err(McpError::invalid_request(format!("merge request {} is not open", params.mr_id), None));
        }
        if !matches!(params.operation.as_str(), "removed" | "downgraded") {
            return Err(McpError::invalid_request(format!("unknown operation {:?} (expected removed or downgraded)", params.operation), None));
        }
        let canonical = params.canonical_scenario_id.trim();
        if canonical.is_empty() || canonical.len() > 256 {
            return Err(McpError::invalid_request("canonical_scenario_id must be a non-empty id of at most 256 characters", None));
        }
        let rationale = params.rationale.trim();
        if rationale.is_empty() || rationale.len() > 4096 {
            return Err(McpError::invalid_request("rationale must be a non-empty explanation of at most 4096 characters", None));
        }
        // The pinned candidate snapshot (design D7, owner review §2): every significant
        // coordinate is recorded here and the grant dies with any of them — the head, the
        // target base, the target branch and the accepted baseline of the change.
        let head = self.resolve_branch_tip(mr.source_repo_id, &mr.source_branch).await.map_err(|error| {
            McpError::invalid_request(format!("the merge request's source head cannot be resolved to pin the authorization: {error}"), None)
        })?;
        let target_tip = self.resolve_branch_tip(mr.target_repo_id, &mr.target_branch).await.map_err(|error| {
            McpError::invalid_request(format!("the target branch cannot be resolved to pin the authorization: {error}"), None)
        })?;
        let target_base = self.git_backend.merge_base(mr.target_repo_id, target_tip, head.clone(), None).await.map_err(|error| {
            McpError::invalid_request(format!("the merge base with the target branch cannot be pinned: {error}"), None)
        })?;
        let changes: Vec<(Option<String>,)> = sqlx::query_as(
            "SELECT DISTINCT sc.created_from_sha FROM agent_provenance ap \
             JOIN repository_change rc ON rc.id = ap.repository_change_id \
             JOIN spec_change sc ON sc.id = rc.spec_change_id \
             WHERE ap.merge_request_id = $1 AND rc.repo_id = $2",
        )
        .bind(params.mr_id)
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read the pinned changes: {error}"), None))?;
        if changes.len() != 1 {
            return Err(McpError::invalid_request(
                format!("the merge request pins {} spec changes — the authorization needs exactly one accepted baseline", changes.len()),
                None,
            ));
        }
        let baseline_sha = changes[0].0.clone().unwrap_or_default();
        sqlx::query(
            "INSERT INTO required_scenario_authorization \
                 (repo_id, merge_request_id, candidate_sha, target_base_sha, target_branch, baseline_sha, canonical_scenario_id, operation, rationale, authorized_by) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT (merge_request_id, canonical_scenario_id, operation, candidate_sha) DO NOTHING",
        )
        .bind(repo_id.as_uuid())
        .bind(params.mr_id)
        .bind(head.as_str())
        .bind(target_base.as_str())
        .bind(&mr.target_branch)
        .bind(&baseline_sha)
        .bind(canonical)
        .bind(&params.operation)
        .bind(rationale)
        .bind(&claims.subject)
        .execute(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to persist the required-scenario authorization: {error}"), None))?;
        let row: (String, String, chrono::DateTime<chrono::Utc>, String, String, String) = sqlx::query_as(
            "SELECT rationale, authorized_by, created_at, target_base_sha, target_branch, baseline_sha \
             FROM required_scenario_authorization \
             WHERE merge_request_id = $1 AND canonical_scenario_id = $2 AND operation = $3 AND candidate_sha = $4",
        )
        .bind(params.mr_id)
        .bind(canonical)
        .bind(&params.operation)
        .bind(head.as_str())
        .fetch_one(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read back the authorization: {error}"), None))?;
        self.record_provenance(
            repo_id,
            &claims.subject,
            kind,
            "authorize_required_scenario",
            &format!("{}/{}/{}", params.mr_id, params.operation, canonical),
            None,
            &ProvenanceMeta::default(),
        )
        .await;
        Ok(Json(RequiredScenarioAuthorizationOutput {
            repo_id: params.repo_id,
            mr_id: params.mr_id,
            canonical_scenario_id: canonical.to_string(),
            operation: params.operation,
            candidate_sha: head.to_string(),
            target_base_sha: row.3,
            target_branch: row.4,
            baseline_sha: row.5,
            rationale: row.0,
            authorized_by: row.1,
            created_at: row.2,
        }))
    }

    pub(crate) async fn get_diff_impl(&self, params: GetDiffParams, parts: http::request::Parts) -> Result<Json<GetDiffOutput>, McpError> {        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_diff", path: None, resource_ref: "" }).await?;
        let mr = self.owned_mr(repo_id, params.mr_id).await?;
        let (target_tip, source_tip) = self.mr_diff_tips(repo_id, &mr, params.mr_id).await?;
        // Live stand 2026-10-07: `target_tip` can be ahead of the fork point by commits this
        // branch never saw. Diffing straight against it showed an unrelated commit target received
        // independently as part of this MR's own diff; mirrors the same fix in REST's `get_mr_diff`
        // (`apps/server::merge_requests`), same reason `mr_diff_tips` mirrors that function at all.
        let diff_base = self
            .git_backend
            .merge_base(repo_id, target_tip.clone(), source_tip.clone(), None)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to compute the diff's common ancestor: {e}"), None))?;
        // REQ-OPS-010: same bound as REST's `GET .../diff` -- this task's
        // own named trap is exactly an MCP tool left calling `unlimited()`
        // after REST started truncating, so the two silently disagree
        // about the same diff.
        let diff = self
            .git_backend
            .diff_tree(repo_id, diff_base, source_tip.clone(), git::DiffBudget::default())
            .await
            .map_err(|e| McpError::internal_error(format!("failed to compute diff: {e}"), None))?;
        Ok(Json(GetDiffOutput {
            target_oid: target_tip.to_string(),
            source_oid: source_tip.to_string(),
            truncated: diff.truncated,
            files: diff.files.into_iter().map(FileChangeSummary::from).collect(),
        }))
    }
}
