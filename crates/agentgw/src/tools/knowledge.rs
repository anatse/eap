//! The bodies of the tools about commit rationale, task references and decisions, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn explain_commit_impl(&self, params: ExplainCommitParams, parts: http::request::Parts) -> Result<Json<ExplainCommitOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "explain_commit", path: None, resource_ref: "" }).await?;

        let sha = self.resolve_ref(repo_id, &params.commit).await?;
        let bundle = self.rationale_graph.rationale_for_commit(repo_id, &sha).await.map_err(|e| McpError::internal_error(format!("failed to resolve rationale: {e}"), None))?;

        Ok(Json(ExplainCommitOutput {
            commit_sha: sha.to_string(),
            commit_message: bundle.commit.as_ref().map(|c| c.message.clone()),
            commit_author: bundle.commit.as_ref().map(|c| c.author_name.clone()),
            decision_records: bundle.decision_records.into_iter().map(DecisionRecordSummary::from).collect(),
            merge_request: bundle.merge_request.map(MergeRequestSummary::from),
            mr_reviews: bundle.mr_reviews.into_iter().map(MrReviewSummary::from).collect(),
            mr_decision_records: bundle.mr_decision_records.into_iter().map(DecisionRecordSummary::from).collect(),
            task_references: bundle.task_references.into_iter().map(TaskReferenceSummary::from).collect(),
        }))
    }

    pub(crate) async fn resolve_task_references_impl(&self, params: ResolveTaskReferencesParams, parts: http::request::Parts) -> Result<Json<ResolveTaskReferencesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "resolve_task_references", path: None, resource_ref: "" }).await?;

        let sha = self.resolve_ref(repo_id, &params.commit).await?;
        let refs = self
            .task_references
            .list_references(repo_id, &sha)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list task references: {e}"), None))?;

        // Same org-pattern url_template lookup `apps/server::task_references::list_references`
        // does over REST (UI-8b), kept in step deliberately -- a small,
        // real duplication, the same shape `resolve_ref` above already
        // accepts for this crate rather than exposing new public surface
        // on `MetadataRepository`/`TaskReferenceRepository` for one caller.
        let url_templates: std::collections::HashMap<String, String> = match self.metadata.get_repository(repo_id).await {
            Ok(repo) => match repo.org_id {
                Some(org_id) => match self.task_references.list_patterns(org_id).await {
                    Ok(patterns) => patterns.into_iter().filter_map(|p| p.url_template.map(|t| (p.tracker_name, t))).collect(),
                    Err(e) => return Err(McpError::internal_error(format!("failed to list task reference patterns: {e}"), None)),
                },
                None => Default::default(),
            },
            Err(e) => return Err(McpError::internal_error(format!("failed to resolve the repository: {e}"), None)),
        };

        let mut references = Vec::with_capacity(refs.len());
        for r in refs {
            let url = url_templates.get(&r.tracker_name).map(|template| metadata::resolve_reference_url(template, &r.reference_text));
            // Best-effort: an unreachable/erroring tracker never fails
            // this whole call, the identical contract `indexer.rs`'s own
            // best-effort `resolve()` call already has at index time.
            let live_title = self.task_tracker.resolve(&r.reference_text).await.unwrap_or(None);
            references.push(ResolvedTaskReference { reference_text: r.reference_text, tracker_name: r.tracker_name, cached_title: r.resolved_title, live_title, url });
        }

        Ok(Json(ResolveTaskReferencesOutput { commit_sha: sha.to_string(), references }))
    }

    pub(crate) async fn find_task_references_impl(&self, params: FindTaskReferencesParams, parts: http::request::Parts) -> Result<Json<FindTaskReferencesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "find_task_references", path: None, resource_ref: "" }).await?;

        if params.reference_text.trim().is_empty() {
            return Err(McpError::invalid_request("reference_text must not be empty", None));
        }

        let refs = self
            .task_references
            .list_references_by_text(repo_id, &params.reference_text)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to search task references: {e}"), None))?;

        // Same org-pattern url_template lookup `resolve_task_references`
        // above (and `apps/server::task_references`'s own REST routes)
        // already duplicate -- kept in step deliberately, the same real,
        // small duplication this crate already accepted for the identical
        // reason there.
        let url_templates: std::collections::HashMap<String, String> = match self.metadata.get_repository(repo_id).await {
            Ok(repo) => match repo.org_id {
                Some(org_id) => match self.task_references.list_patterns(org_id).await {
                    Ok(patterns) => patterns.into_iter().filter_map(|p| p.url_template.map(|t| (p.tracker_name, t))).collect(),
                    Err(e) => return Err(McpError::internal_error(format!("failed to list task reference patterns: {e}"), None)),
                },
                None => Default::default(),
            },
            Err(e) => return Err(McpError::internal_error(format!("failed to resolve the repository: {e}"), None)),
        };

        let matches = refs
            .into_iter()
            .map(|r| {
                let url = url_templates.get(&r.tracker_name).map(|template| metadata::resolve_reference_url(template, &r.reference_text));
                TaskReferenceMatch { sha: r.sha.to_string(), tracker_name: r.tracker_name, resolved_title: r.resolved_title, url, created_at: r.created_at }
            })
            .collect();

        Ok(Json(FindTaskReferencesOutput { reference_text: params.reference_text, matches }))
    }

    pub(crate) async fn record_decision_impl(&self, params: RecordDecisionParams, parts: http::request::Parts) -> Result<Json<RecordDecisionOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Read, "record_decision", None).await?;
        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;

        if params.title.is_empty() {
            return Err(McpError::invalid_request("title must not be empty", None));
        }
        if params.commit.is_none() && params.mr_id.is_none() {
            return Err(McpError::invalid_request("at least one of commit/mr_id must be given", None));
        }
        let sha = match &params.commit {
            Some(rref) if !rref.is_empty() => Some(self.resolve_ref(repo_id, rref).await?),
            _ => None,
        };
        if let Some(confidence) = params.confidence
            && !(0.0..=1.0).contains(&confidence)
        {
            return Err(McpError::invalid_request(format!("confidence must be between 0.0 and 1.0, got {confidence}"), None));
        }

        // NF-4: `author_kind` derives from the real `TokenKind` this call
        // authenticated with, never from anything the caller could
        // assert directly -- the same reasoning `record_provenance`'s
        // own `token_kind` column already follows.
        let author_kind = match kind {
            auth::pat::TokenKind::Human => "human",
            auth::pat::TokenKind::Agent => "agent",
        };
        let record = self
            .rationale_graph
            .create_decision_record(Uuid::new_v4(), repo_id, &params.title, &params.body, &claims.subject, sha.as_ref(), params.mr_id, author_kind, params.confidence)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to record the decision: {e}"), None))?;

        // The rationale row is the source of truth. Embedding is an auxiliary
        // read model: a transient model/database failure must not turn a
        // successfully recorded decision into a false negative; startup
        // backfill will repair it.
        let decision_passage = format!("passage: decision record {}\n{}", record.title, record.body);
        match self.embedder.embed(&[decision_passage]).await {
            Ok(mut embeddings) if !embeddings.is_empty() => {
                if let Err(error) = self
                    .vector_index
                    .upsert_decision_record_embedding(
                        record.id,
                        repo_id,
                        &record.title,
                        &record.body,
                        record.commit_sha.as_ref().map(|sha| sha.as_str()),
                        record.mr_id,
                        &record.author_kind,
                        record.created_at,
                        self.embedder.model_id(),
                        &embeddings.remove(0),
                    )
                    .await
                {
                    tracing::warn!(%error, decision_id = %record.id, "decision recorded but semantic indexing failed");
                }
            }
            Ok(_) => tracing::warn!(decision_id = %record.id, "decision recorded but embedder returned no vector"),
            Err(error) => tracing::warn!(%error, decision_id = %record.id, "decision recorded but semantic embedding failed"),
        }

        let meta = ProvenanceMeta { model_id: params.model_id.clone(), session_id: Self::session_id_header(&parts), prompt_hash: params.prompt_hash.clone(), agent_run_id: params.agent_run_id, ..Default::default() };
        self.record_provenance(repo_id, &claims.subject, kind, "record_decision", &record.id.to_string(), None, &meta).await;

        Ok(Json(RecordDecisionOutput { id: record.id }))
    }
}
