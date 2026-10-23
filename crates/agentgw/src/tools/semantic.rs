//! The bodies of the tools about semantic search, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn semantic_search_commits_impl(&self, params: SemanticSearchCommitsParams, parts: http::request::Parts) -> Result<Json<SemanticSearchCommitsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_commits", path: None, resource_ref: "" }).await?;

        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_MAX_LIMIT);

        let mut query_embedding = self
            .embedder
            .embed(std::slice::from_ref(&params.query))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?;
        let query_vector = query_embedding.pop().ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;

        let hits = self
            .vector_index
            .search_commits(repo_id, self.embedder.model_id(), &query_vector, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("semantic search failed: {e}"), None))?;

        Ok(Json(SemanticSearchCommitsOutput { hits: hits.into_iter().map(|h| SemanticCommitHit { sha: h.sha, distance: h.distance }).collect() }))
    }

    pub(crate) async fn semantic_search_code_impl(&self, params: SemanticSearchCodeParams, parts: http::request::Parts) -> Result<Json<SemanticSearchCodeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_code", path: None, resource_ref: "" }).await?;
        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_CODE_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_CODE_MAX_LIMIT);
        let query_embedding = self
            .embedder
            .embed(&[format!("query: {}", params.query)])
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;
        let hits = self
            .vector_index
            .search_code_chunks(repo_id, self.embedder.model_id(), &query_embedding, limit, SEMANTIC_SEARCH_CODE_PER_FILE, params.include_tests.unwrap_or(false))
            .await
            .map_err(|e| McpError::internal_error(format!("semantic code search failed: {e}"), None))?;
        // A path-scoped grant sees only its own paths.
        let hits: Vec<_> = hits.into_iter().filter(|hit| claims.agent_scope.path_globs.as_ref().is_none_or(|globs| globs.iter().any(|glob| path_glob_matches(&hit.path, glob)))).collect();
        let seen: Vec<String> = hits.iter().map(|hit| hit.path.clone()).collect();
        self.note_run_sources(&claims, "semantic_search_code", "file", seen).await;
        Ok(Json(SemanticSearchCodeOutput {
            hits: hits
                .into_iter()
                .map(|hit| SemanticCodeHitOutput { path: hit.path, start_line: hit.start_line, end_line: hit.end_line, preview: hit.preview, is_test: hit.is_test, blob_oid: hit.blob_oid, distance: hit.distance })
                .collect(),
        }))
    }

    pub(crate) async fn semantic_search_files_impl(&self, params: SemanticSearchFilesParams, parts: http::request::Parts) -> Result<Json<SemanticSearchFilesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_files", path: None, resource_ref: "" }).await?;
        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_FILES_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_FILES_MAX_LIMIT);
        let query = format!("query: {}", params.query);
        let query_embedding = self
            .embedder
            .embed(&[query])
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;
        let hits = self
            .vector_index
            .search_files(repo_id, self.embedder.model_id(), &query_embedding, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("semantic file search failed: {e}"), None))?;
        // A path-scoped grant sees only its own paths.
        let hits: Vec<_> = hits.into_iter().filter(|hit| claims.agent_scope.path_globs.as_ref().is_none_or(|globs| globs.iter().any(|glob| path_glob_matches(&hit.path, glob)))).collect();
        let seen: Vec<String> = hits.iter().map(|hit| hit.path.clone()).collect();
        self.note_run_sources(&claims, "semantic_search_files", "file", seen).await;
        Ok(Json(SemanticSearchFilesOutput {
            hits: hits.into_iter().map(|hit| SemanticFileHitOutput { path: hit.path, blob_oid: hit.blob_oid, distance: hit.distance }).collect(),
        }))
    }

    pub(crate) async fn semantic_search_merge_requests_impl(&self, params: SemanticSearchMergeRequestsParams, parts: http::request::Parts) -> Result<Json<SemanticSearchMergeRequestsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_merge_requests", path: None, resource_ref: "" }).await?;
        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_MRS_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_MRS_MAX_LIMIT);
        let query = format!("query: {}", params.query);
        let query_embedding = self
            .embedder
            .embed(&[query])
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;
        let hits = self
            .vector_index
            .search_merge_requests(repo_id, self.embedder.model_id(), &query_embedding, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("semantic Merge Request search failed: {e}"), None))?;
        Ok(Json(SemanticSearchMergeRequestsOutput {
            hits: hits
                .into_iter()
                .map(|hit| SemanticMergeRequestHitOutput {
                    mr_id: hit.mr_id,
                    title: hit.title,
                    description: hit.description,
                    source_sha: hit.source_sha,
                    distance: hit.distance,
                })
                .collect(),
        }))
    }

    pub(crate) async fn semantic_search_specifications_impl(&self, params: SemanticSearchSpecificationsParams, parts: http::request::Parts) -> Result<Json<SemanticSearchSpecificationsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_specifications", path: None, resource_ref: "" }).await?;
        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_SPECS_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_SPECS_MAX_LIMIT);
        let query = format!("query: {}", params.query);
        let query_embedding = self
            .embedder
            .embed(&[query])
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;
        let hits = self
            .vector_index
            .search_spec_requirements(repo_id, self.embedder.model_id(), &query_embedding, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("semantic OpenSpec search failed: {e}"), None))?;
        let seen: Vec<String> = hits.iter().map(|hit| hit.requirement_key.clone()).collect();
        self.note_run_sources(&claims, "semantic_search_specifications", "requirement", seen).await;
        Ok(Json(SemanticSearchSpecificationsOutput {
            hits: hits
                .into_iter()
                .map(|hit| SemanticSpecificationHitOutput {
                    requirement_id: hit.requirement_id,
                    capability_key: hit.capability_key,
                    requirement_key: hit.requirement_key,
                    name: hit.name,
                    text: hit.text,
                    source_sha: hit.source_sha,
                    distance: hit.distance,
                })
                .collect(),
        }))
    }

    pub(crate) async fn semantic_search_architecture_impl(&self, params: SemanticSearchArchitectureParams, parts: http::request::Parts) -> Result<Json<SemanticSearchArchitectureOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_architecture", path: None, resource_ref: "" }).await?;
        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_ARCH_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_ARCH_MAX_LIMIT);
        let query = format!("query: {}", params.query);
        let query_embedding = self
            .embedder
            .embed(&[query])
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;
        let hits = self
            .vector_index
            .search_architecture_elements(repo_id, self.embedder.model_id(), &query_embedding, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("semantic architecture search failed: {e}"), None))?;
        Ok(Json(SemanticSearchArchitectureOutput {
            hits: hits
                .into_iter()
                .map(|hit| SemanticArchitectureElementHitOutput {
                    element_id: hit.element_id,
                    stable_id: hit.stable_id,
                    name: hit.name,
                    kind: hit.kind,
                    source_sha: hit.source_sha,
                    distance: hit.distance,
                })
                .collect(),
        }))
    }

    pub(crate) async fn semantic_search_decisions_impl(&self, params: SemanticSearchDecisionsParams, parts: http::request::Parts) -> Result<Json<SemanticSearchDecisionsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "semantic_search_decisions", path: None, resource_ref: "" }).await?;
        if params.query.trim().is_empty() {
            return Err(McpError::invalid_request("query must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEMANTIC_SEARCH_DECISIONS_DEFAULT_LIMIT).clamp(1, SEMANTIC_SEARCH_DECISIONS_MAX_LIMIT);
        let query = format!("query: decision rationale {}", params.query);
        let query_embedding = self
            .embedder
            .embed(&[query])
            .await
            .map_err(|e| McpError::internal_error(format!("failed to embed the query: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| McpError::internal_error("embedder returned no vector for the query", None))?;
        let hits = self
            .vector_index
            .search_decision_records(repo_id, self.embedder.model_id(), &query_embedding, limit)
            .await
            .map_err(|e| McpError::internal_error(format!("semantic decision search failed: {e}"), None))?;
        Ok(Json(SemanticSearchDecisionsOutput {
            hits: hits
                .into_iter()
                .map(|hit| SemanticDecisionRecordHitOutput {
                    decision_id: hit.decision_id,
                    title: hit.title,
                    body: hit.body,
                    commit_sha: hit.commit_sha,
                    mr_id: hit.mr_id,
                    author_kind: hit.author_kind,
                    created_at: hit.created_at,
                    distance: hit.distance,
                })
                .collect(),
        }))
    }
}
