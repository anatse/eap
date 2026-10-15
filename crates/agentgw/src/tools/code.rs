//! The bodies of the tools about the repository tree, files, blame, search and code references, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

const FILE_CONTENT_MAX_LINES: usize = 400;

fn file_content_window(content: &str, start_line: Option<usize>, end_line: Option<usize>, cursor: Option<&str>) -> std::result::Result<(usize, usize, usize, String), &'static str> {
    if cursor.is_some() && (start_line.is_some() || end_line.is_some()) {
        return Err("cursor cannot be combined with start_line or end_line");
    }
    let cursor_line = cursor.map(|value| value.parse::<usize>().map_err(|_| "cursor must be a positive line number")).transpose()?;
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let total = lines.len();
    let start = cursor_line.or(start_line).unwrap_or(1);
    if start == 0 {
        return Err("start_line must be 1-based");
    }
    if total > 0 && start > total {
        return Err("start_line is past the end of the file");
    }
    let requested_end = end_line.unwrap_or_else(|| start.saturating_add(FILE_CONTENT_MAX_LINES - 1));
    if requested_end < start {
        return Err("end_line must not be before start_line");
    }
    let end = requested_end.min(start.saturating_add(FILE_CONTENT_MAX_LINES - 1)).min(total);
    let window = if start > total { String::new() } else { lines[(start - 1)..end].concat() };
    Ok((start, end, total, window))
}



impl AgentGateway {    pub(crate) async fn get_repo_tree_impl(&self, params: GetRepoTreeParams, parts: http::request::Parts) -> Result<Json<GetRepoTreeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_repo_tree", path: Some(&params.path), resource_ref: "" }).await?;

        let oid = self.resolve_ref(repo_id, &params.r#ref).await?;
        match self.git_backend.list_tree(repo_id, oid, &params.path).await {
            Ok(Some(entries)) => Ok(Json(GetRepoTreeOutput {
                entries: entries.into_iter().map(|e| TreeEntrySummary { name: e.name, oid: e.oid.to_string(), is_dir: e.is_dir }).collect(),
            })),
            Ok(None) => Err(McpError::invalid_request("path not found, or not a directory", None)),
            Err(e) => Err(McpError::internal_error(format!("failed to list tree: {e}"), None)),
        }
    }

    pub(crate) async fn get_file_content_impl(&self, params: GetFileContentParams, parts: http::request::Parts) -> Result<Json<GetFileContentOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_file_content", path: Some(&params.path), resource_ref: "" }).await?;

        let oid = self.resolve_ref(repo_id, &params.r#ref).await?;
        let source_sha = oid.to_string();
        match self.git_backend.read_blob_at_path(repo_id, oid, &params.path).await {
            Ok(Some(bytes)) => {
                // Keep binary classification aligned with the REST blob reader.
                let looks_binary = git::has_binary_extension(&params.path) || bytes.contains(&0);
                let content = if looks_binary { None } else { String::from_utf8(bytes.clone()).ok() };
                let is_binary = looks_binary || content.is_none();
                let (content, start_line, end_line, total_lines, truncated, next_cursor) = if let Some(content) = content {
                    let (start, end, total, window) = match file_content_window(&content, params.start_line, params.end_line, params.cursor.as_deref()) {
                        Ok(window) => window,
                        Err(message) => return Err(McpError::invalid_request(message, None)),
                    };
                    let truncated = end < total;
                    let next_cursor = truncated.then(|| (end + 1).to_string());
                    (Some(window), start, end, total, truncated, next_cursor)
                } else {
                    (None, 0, 0, 0, false, None)
                };
                self.note_run_sources(&claims, "get_file_content", "file", vec![params.path.clone()]).await;
                Ok(Json(GetFileContentOutput {
                    path: params.path, source_sha, size: bytes.len(), is_binary, start_line, end_line,
                    total_lines, truncated, next_cursor, content,
                }))
            }
            Ok(None) => Err(McpError::invalid_request("path not found", None)),
            Err(e) => Err(McpError::internal_error(format!("failed to read blob: {e}"), None)),
        }
    }

    pub(crate) async fn get_blame_impl(&self, params: GetBlameParams, parts: http::request::Parts) -> Result<Json<GetBlameOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_blame", path: Some(&params.path), resource_ref: "" }).await?;

        let oid = self.resolve_ref(repo_id, &params.r#ref).await?;
        match self.git_backend.blame(repo_id, oid, &params.path).await {
            Ok(Some(lines)) => Ok(Json(GetBlameOutput {
                lines: lines
                    .into_iter()
                    .map(|l| BlameLineSummary { oid: l.oid.to_string(), author_name: l.author.name, author_email: l.author.email, author_time: l.author_time, summary: l.summary, line_number: l.line_number, content: l.content })
                    .collect(),
            })),
            Ok(None) => Err(McpError::invalid_request("path not found", None)),
            Err(e) => Err(McpError::internal_error(format!("failed to compute blame: {e}"), None)),
        }
    }

    pub(crate) async fn search_commits_impl(&self, params: SearchCommitsParams, parts: http::request::Parts) -> Result<Json<SearchCommitsOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "search_commits")?;
        if params.q.trim().is_empty() {
            return Err(McpError::invalid_request("q must not be empty", None));
        }
        let limit = params.limit.unwrap_or(SEARCH_DEFAULT_LIMIT).clamp(1, SEARCH_MAX_LIMIT);
        let repo_id = params.repo_id.map(RepoId::new);

        let candidates = self
            .search_index
            .search(&params.q, repo_id, limit * SEARCH_OVERFETCH_FACTOR)
            .map_err(|e| McpError::invalid_request(format!("search failed: {e}"), None))?;

        let mut hits = Vec::with_capacity(limit);
        for hit in candidates {
            if hits.len() >= limit {
                break;
            }
            if self.authorizer.enforce(&claims, Resource::Repository(hit.repo_id), Action::Read).await.is_err() {
                // Not an error worth surfacing -- a caller without read
                // access to a matched repo is the expected, common case
                // for any broad query, exactly matching search_api's own
                // reasoning for the identical skip.
                continue;
            }
            hits.push(CommitHitSummary {
                repo_id: hit.repo_id.as_uuid(),
                sha: hit.sha,
                message: hit.message,
                author_name: hit.author_name,
                author_email: hit.author_email,
                author_time: hit.author_time,
                score: hit.score,
            });
        }

        Ok(Json(SearchCommitsOutput { hits }))
    }

    pub(crate) async fn search_code_impl(&self, params: SearchCodeParams, parts: http::request::Parts) -> Result<Json<SearchCodeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "search_code", path: params.path_prefix.as_deref(), resource_ref: "" }).await?;
        let words = git::code_rank::query_words(&params.query);
        if words.is_empty() {
            return Err(McpError::invalid_request("query holds no word to search for: give identifiers or words of three letters or more", None));
        }
        if let Some(prefix) = params.path_prefix.as_deref()
            && !edit_scope::repository_relative(prefix.trim_matches('/')) && !prefix.trim_matches('/').is_empty() {
                return Err(McpError::invalid_request("path_prefix must be a path inside the repository", None));
            }
        let limit = usize::try_from(params.limit.unwrap_or(SEARCH_CODE_DEFAULT_LIMIT)).unwrap_or(1).clamp(1, SEARCH_CODE_MAX_LIMIT);
        let oid = self.resolve_ref(repo_id, params.r#ref.as_deref().unwrap_or("")).await?;
        let source_sha = oid.to_string();
        let limits = git::GrepLimits {
            exclude_prefixes: [".git", "target", "vendor", "node_modules", "dist", "build"].map(str::to_owned).to_vec(),
            max_hits: 0,
            max_file_bytes: 2 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024,
        };
        // A path-scoped grant sees only its own paths: cut before the answer's size is, so a hidden file never takes a place.
        let found = self
            .git_backend
            .search_tree(repo_id, oid, &words, params.path_prefix.as_deref().filter(|prefix| !prefix.trim_matches('/').is_empty()), &limits, SEARCH_CODE_MAX_LIMIT * 8)
            .await
            .map_err(|e| McpError::internal_error(format!("code search failed: {e}"), None))?;
        let visible: Vec<_> = found
            .files
            .into_iter()
            .filter(|file| claims.agent_scope.path_globs.as_ref().is_none_or(|globs| globs.iter().any(|glob| path_glob_matches(&file.path, glob))))
            .collect();
        let files_matched = if claims.agent_scope.path_globs.is_some() { visible.len() } else { found.files_matched };
        let hits: Vec<SearchCodeHit> = visible
            .into_iter()
            .take(limit)
            .map(|file| SearchCodeHit {
                path: file.path,
                score: (file.score * 10.0).round() / 10.0,
                lines: file.lines.into_iter().map(|line| SearchCodeLine { line: line.line, text: line.text, words: line.words }).collect(),
            })
            .collect();
        let seen: Vec<String> = hits.iter().map(|hit| hit.path.clone()).collect();
        self.note_run_sources(&claims, "search_code", "file", seen).await;
        Ok(Json(SearchCodeOutput { words, source_sha, files_matched, truncated: found.truncated, hits }))
    }

    pub(crate) async fn index_repository_impl(&self, params: IndexRepositoryParams, parts: http::request::Parts) -> Result<Json<IndexRepositoryOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "index_repository", path: None, resource_ref: "" }).await?;

        let commit = self.resolve_ref(repo_id, &params.r#ref).await?;

        let checkout = tempfile::tempdir().map_err(|e| McpError::internal_error(format!("failed to create a temp checkout dir: {e}"), None))?;
        self.git_backend.export_worktree(repo_id, commit.clone(), checkout.path()).await.map_err(|e| {
            McpError::internal_error(format!("failed to check out {commit} for indexing: {e}"), None)
        })?;

        let scip_output_path = checkout.path().join("index.scip");
        let ra_output = tokio::process::Command::new("rust-analyzer")
            .arg("scip")
            .arg(checkout.path())
            .arg("--output")
            .arg(&scip_output_path)
            .output()
            .await
            .map_err(|e| McpError::internal_error(format!("failed to spawn rust-analyzer: {e}"), None))?;
        if !ra_output.status.success() {
            return Err(McpError::internal_error(format!("rust-analyzer scip failed: {}", String::from_utf8_lossy(&ra_output.stderr)), None));
        }
        let scip_bytes = tokio::fs::read(&scip_output_path)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read rust-analyzer's own output: {e}"), None))?;

        let occurrences_indexed = self
            .code_intel
            .index_scip_bytes(repo_id, commit.as_str(), &scip_bytes)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to store the index: {e}"), None))?;

        Ok(Json(IndexRepositoryOutput { commit: commit.to_string(), occurrences_indexed }))
    }

    pub(crate) async fn find_code_references_impl(&self, params: FindCodeReferencesParams, parts: http::request::Parts) -> Result<Json<FindCodeReferencesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "find_code_references", path: None, resource_ref: "" }).await?;

        let occurrences: Vec<CodeOccurrenceSummary> = self
            .code_intel
            .find_occurrences(repo_id, &params.query, params.only_definitions)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to query the code index: {e}"), None))?
            .into_iter()
            .map(|o| CodeOccurrenceSummary {
                symbol: o.symbol,
                display_name: o.display_name,
                relative_path: o.relative_path,
                is_definition: o.is_definition,
                start_line: o.start_line,
                start_char: o.start_char,
                end_line: o.end_line,
                end_char: o.end_char,
            })
            .collect();

        let seen: Vec<String> = occurrences.iter().map(|o: &CodeOccurrenceSummary| o.relative_path.clone()).collect();
        self.note_run_sources(&claims, "find_code_references", "file", seen).await;
        Ok(Json(FindCodeReferencesOutput { occurrences }))
    }
}

#[cfg(test)]
mod file_content_window_tests {
    use super::file_content_window;

    #[test]
    fn file_read_range_returns_sha_ready_line_pages_with_continuation() {
        let content = (1..=401).map(|line| format!("line {line}\n")).collect::<String>();
        let (start, end, total, first) = file_content_window(&content, None, None, None).unwrap();
        assert_eq!((start, end, total), (1, 400, 401));
        assert!(first.starts_with("line 1\n") && first.ends_with("line 400\n"));
        let (start, end, total, next) = file_content_window(&content, None, None, Some("401")).unwrap();
        assert_eq!((start, end, total), (401, 401, 401));
        assert_eq!(next, "line 401\n");
    }

    #[test]
    fn file_read_range_rejects_conflicting_or_invalid_cursor() {
        assert!(file_content_window("one\n", Some(1), None, Some("2")).is_err());
        assert!(file_content_window("one\n", None, None, Some("bad")).is_err());
        assert!(file_content_window("one\n", Some(2), None, None).is_err());
    }
}
