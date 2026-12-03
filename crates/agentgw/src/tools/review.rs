//! The bodies of the tools about comments, review tasks and check runs, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn list_comments_impl(&self, params: ListCommentsParams, parts: http::request::Parts) -> Result<Json<ListCommentsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_comments", path: None, resource_ref: "" }).await?;
        let sha = common::Oid::new(params.sha).map_err(|e| McpError::invalid_request(format!("invalid sha: {e}"), None))?;
        let comments = self.commit_comments.list_comments(repo_id, &sha).await.map_err(|e| McpError::internal_error(format!("failed to list comments: {e}"), None))?;
        Ok(Json(ListCommentsOutput { comments: comments.into_iter().map(CommitCommentSummary::from).collect() }))
    }

    pub(crate) async fn list_replies_impl(&self, params: ListRepliesParams, parts: http::request::Parts) -> Result<Json<ListRepliesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_replies", path: None, resource_ref: "" }).await?;
        let root = self.commit_comments.get_comment(params.comment_id).await.map_err(|e| McpError::invalid_request(format!("invalid comment_id: {e}"), None))?;
        if root.repo_id != repo_id {
            return Err(McpError::invalid_request("invalid comment_id", None));
        }
        let limit = params.limit.unwrap_or(20).clamp(1, 100);
        let (replies, total) = tokio::try_join!(self.commit_comments.list_replies(params.comment_id, params.after, limit), self.commit_comments.count_replies(params.comment_id))
            .map_err(|e| McpError::internal_error(format!("failed to list replies: {e}"), None))?;
        Ok(Json(ListRepliesOutput { replies: replies.into_iter().map(CommitCommentSummary::from).collect(), total }))
    }

    pub(crate) async fn transition_review_task_impl(&self, params: TransitionReviewTaskParams, parts: http::request::Parts) -> Result<Json<CommitCommentSummary>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "transition_review_task", None).await?;
        let target = ReviewTaskState::parse(&params.state).map_err(|e| McpError::invalid_request(e.to_string(), None))?;
        let (category, severity) = parse_comment_classification(params.category.as_deref(), params.severity.as_deref())?;
        let comment = self.commit_comments.get_comment(params.comment_id).await.map_err(|e| McpError::invalid_request(format!("invalid comment_id: {e}"), None))?;
        if comment.repo_id != repo_id { return Err(McpError::invalid_request("invalid comment_id", None)); }
        let actor_kind = match kind { auth::pat::TokenKind::Human => metadata::ReviewAuthorKind::Human, auth::pat::TokenKind::Agent => metadata::ReviewAuthorKind::Agent };
        let category_after = category.or(comment.category);
        let severity_after = severity.or(comment.severity);
        metadata::validate_review_task_transition(&comment, &claims.subject, actor_kind, target, category_after, severity_after).map_err(|e| McpError::invalid_request(e.to_string(), None))?;
        let updated = self.commit_comments.transition_review_task(repo_id, params.comment_id, target, &claims.subject, actor_kind, claims.agent_scope.agent_run_id, category, severity, params.reason.as_deref()).await.map_err(|e| McpError::internal_error(format!("failed to transition review task: {e}"), None))?;
        let meta = ProvenanceMeta { model_id: params.model_id, session_id: Self::session_id_header(&parts), prompt_hash: params.prompt_hash, ..Default::default() };
        self.record_provenance(repo_id, &claims.subject, kind, "transition_review_task", &params.comment_id.to_string(), None, &meta).await;
        Ok(Json(CommitCommentSummary::from(updated)))
    }

    pub(crate) async fn list_review_task_history_impl(&self, params: ListReviewTaskHistoryParams, parts: http::request::Parts) -> Result<Json<ListReviewTaskHistoryOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        let resource_ref = params.comment_id.to_string();
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_review_task_history", path: None, resource_ref: &resource_ref }).await?;
        let comment = self.commit_comments.get_comment(params.comment_id).await.map_err(|e| McpError::invalid_request(format!("invalid comment_id: {e}"), None))?;
        if comment.repo_id != repo_id { return Err(McpError::invalid_request("invalid comment_id", None)); }
        let history = self.commit_comments.list_review_task_history(repo_id, params.comment_id).await.map_err(|e| McpError::internal_error(format!("failed to list review task history: {e}"), None))?;
        Ok(Json(ListReviewTaskHistoryOutput { history: history.into_iter().map(ReviewTaskHistorySummary::from).collect() }))
    }

    pub(crate) async fn post_comment_impl(&self, params: PostCommentParams, parts: http::request::Parts) -> Result<Json<CommitCommentSummary>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "post_comment", params.file_path.as_deref()).await?;
        if params.body.trim().is_empty() {
            return Err(McpError::invalid_request("body must not be empty", None));
        }
        if params.file_path.is_some() != params.line.is_some() {
            return Err(McpError::invalid_request(
                "file_path and line must both be set (an anchored/inline comment) or both omitted (a general comment)",
                None,
            ));
        }
        if params.sha.is_some() == params.mr_id.is_some() {
            return Err(McpError::invalid_request("exactly one of sha and mr_id must be set", None));
        }
        if params.sha.is_some() && (params.diff_base_sha.is_some() || params.diff_head_sha.is_some() || params.side.is_some() || params.line_end.is_some()) {
            return Err(McpError::invalid_request(
                "diff_base_sha/diff_head_sha/side/line_end are not meaningful on a commit comment -- a lone commit has no second side to diff it against; post to the merge request instead",
                None,
            ));
        }
        let any_anchor_field = params.diff_base_sha.is_some() || params.diff_head_sha.is_some() || params.side.is_some();
        let all_anchor_fields = params.diff_base_sha.is_some() && params.diff_head_sha.is_some() && params.side.is_some();
        if any_anchor_field && !all_anchor_fields {
            return Err(McpError::invalid_request("diff_base_sha, diff_head_sha, and side must all be set together, or all omitted", None));
        }
        if params.line_end.is_some() && !all_anchor_fields {
            return Err(McpError::invalid_request("line_end requires diff_base_sha, diff_head_sha, and side to also be set", None));
        }
        // Only on the MR-anchored path: a commit comment's file_path/line
        // never needed a diff anchor and still doesn't (checked just
        // above, this path never reaches here with any anchor field set).
        if params.mr_id.is_some() && all_anchor_fields != params.file_path.is_some() {
            return Err(McpError::invalid_request("an anchor (diff_base_sha/diff_head_sha/side) requires file_path and line, and vice versa", None));
        }
        let mr = match params.mr_id {
            Some(mr_id) => Some(self.owned_mr(repo_id, mr_id).await?),
            None => None,
        };
        let (category, severity) = parse_comment_classification(params.category.as_deref(), params.severity.as_deref())?;

        let base_sha = params.diff_base_sha.as_deref().map(|s| common::Oid::new(s.to_string())).transpose().map_err(|e| McpError::invalid_request(format!("invalid diff_base_sha: {e}"), None))?;
        let head_sha = params.diff_head_sha.as_deref().map(|s| common::Oid::new(s.to_string())).transpose().map_err(|e| McpError::invalid_request(format!("invalid diff_head_sha: {e}"), None))?;
        let side = params.side.as_deref().map(parse_comment_side).transpose()?;
        let anchor = match (&base_sha, &head_sha, side) {
            (Some(base_sha), Some(head_sha), Some(side)) => {
                let line = params.line.expect("checked above: file_path.is_some() == line.is_some(), and anchor requires file_path");
                let line_end = params.line_end.unwrap_or(line);
                let diff = self
                    .git_backend
                    .diff_tree(repo_id, base_sha.clone(), head_sha.clone(), git::DiffBudget::default())
                    .await
                    .map_err(|e| McpError::invalid_request(format!("diff anchor could not be resolved (diff_base_sha {base_sha}, diff_head_sha {head_sha}): {e}"), None))?;
                let path = params.file_path.as_deref().expect("checked above: anchor requires file_path");
                if !anchor_range_in_diff(&diff.files, path, side, line, line_end) {
                    return Err(McpError::invalid_request(
                        format!("diff_base_sha/diff_head_sha's diff has no {} line {line}..={line_end} at {path:?}", side.as_str()),
                        None,
                    ));
                }
                Some(metadata::DiffAnchor { base_sha, head_sha, side, line_end: params.line_end })
            }
            _ => None,
        };

        // `review-work-items` task 2.6 (design.md "Атрибуция"): built
        // only from the caller's own already-verified `claims` -- never
        // from anything in `params` -- and never re-derived from
        // `claims.subject` alone (see this same trap's own doc on
        // `metadata::CommentAttribution`).
        let attribution = metadata::CommentAttribution {
            author_kind: match kind {
                auth::pat::TokenKind::Human => metadata::ReviewAuthorKind::Human,
                auth::pat::TokenKind::Agent => metadata::ReviewAuthorKind::Agent,
            },
            grant_id: claims.grant_id,
            grant_name: claims.grant_name.as_deref(),
            agent_run_id: claims.agent_scope.agent_run_id,
        };
        let comment = match (params.sha.as_deref(), params.mr_id) {
            (Some(raw_sha), None) => {
                let sha = common::Oid::new(raw_sha.to_string()).map_err(|e| McpError::invalid_request(format!("invalid sha: {e}"), None))?;
                // `review-work-items` task 2.2 (design.md R1): mirrors
                // `apps/server::commit_comments::resolve_reply_to` exactly,
                // since this crate cannot depend on `apps/server` to reuse
                // it directly.
                let reply_to = match params.parent_id {
                    Some(parent_id) => {
                        let parent = self.commit_comments.get_comment(parent_id).await.map_err(|e| McpError::invalid_request(format!("invalid parent_id: {e}"), None))?;
                        if parent.mr_id.is_some() || parent.sha.as_ref() != Some(&sha) {
                            return Err(McpError::invalid_request("a reply must target the same commit or merge request as the comment it replies to", None));
                        }
                        Some(metadata::ReplyTo { parent_id, root_id: parent.root_id.unwrap_or(parent.id) })
                    }
                    None => None,
                };
                self.commit_comments
                    .create_comment(
                        Uuid::new_v4(),
                        repo_id,
                        CommentTarget::Commit(&sha),
                        &claims.subject,
                        params.body.trim(),
                        params.file_path.as_deref(),
                        params.line,
                        category,
                        severity,
                        None,
                        Some(attribution),
                        reply_to,
                    )
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to post comment: {e}"), None))?
            }
            (None, Some(mr_id)) => {
                let reply_to = match params.parent_id {
                    Some(parent_id) => {
                        let parent = self.commit_comments.get_comment(parent_id).await.map_err(|e| McpError::invalid_request(format!("invalid parent_id: {e}"), None))?;
                        if parent.mr_id != Some(mr_id) {
                            return Err(McpError::invalid_request("a reply must target the same commit or merge request as the comment it replies to", None));
                        }
                        Some(metadata::ReplyTo { parent_id, root_id: parent.root_id.unwrap_or(parent.id) })
                    }
                    None => None,
                };
                self.commit_comments
                    .create_comment(
                        Uuid::new_v4(),
                        repo_id,
                        CommentTarget::MergeRequest(mr_id),
                        &claims.subject,
                        params.body.trim(),
                        params.file_path.as_deref(),
                        params.line,
                        category,
                        severity,
                        anchor,
                        Some(attribution),
                        reply_to,
                    )
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to post comment: {e}"), None))?
            }
            _ => unreachable!("sha/mr_id one-of-two was validated above"),
        };

        let meta = ProvenanceMeta { model_id: params.model_id.clone(), session_id: Self::session_id_header(&parts), prompt_hash: params.prompt_hash.clone(), ..Default::default() };
        self.record_provenance(repo_id, &claims.subject, kind, "post_comment", &comment.id.to_string(), None, &meta).await;

        // `agent-task-orchestration` task 3.3: built independently from
        // `apps/server::events::CommentPosted`'s own construction, same
        // crate-boundary reason `publish_task_status_changed`'s own doc
        // gives -- every key present, `null` when unset, matching that
        // struct's own field-for-field shape exactly (its own doc
        // explains why: this task's DoD requires REST and MCP delivery
        // to be indistinguishable).
        let payload = serde_json::json!({
            "comment_id": comment.id.to_string(),
            "repo_id": repo_id.as_uuid().to_string(),
            "sha": comment.sha.as_ref().map(|s| s.as_str().to_string()),
            "mr_id": comment.mr_id.map(|id| id.to_string()),
            "author_subject": comment.author_subject.clone(),
            "body": comment.body.clone(),
            "file_path": comment.file_path.clone(),
            "line": comment.line,
            "category": comment.category.map(|c| c.as_str().to_string()),
            "severity": comment.severity.map(|s| s.as_str().to_string()),
            "occurred_at": comment.created_at.to_rfc3339(),
        });
        self.record_feedback_event(repo_id, "comment-posted", &comment.id.to_string(), payload).await;

        if comment.category.as_ref().is_some_and(|value| value.as_str() == "issue")
            && let Some(mr) = mr.as_ref()
        {
            self.create_review_follow_up_task(mr).await?;
        }

        Ok(Json(CommitCommentSummary::from(comment)))
    }

    pub(crate) async fn post_check_run_impl(&self, params: PostCheckRunParams, parts: http::request::Parts) -> Result<Json<CheckRunSummary>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "post_check_run", path: None, resource_ref: "" }).await?;
        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "post_check_run", &[], false, false, false).await?;
        }
        if let Some(mr_id) = params.mr_id {
            self.owned_mr(repo_id, mr_id).await?;
        }
        let sha = common::Oid::new(params.sha).map_err(|e| McpError::invalid_request(format!("invalid sha: {e}"), None))?;
        if params.context.is_empty() {
            return Err(McpError::invalid_request("context must not be empty", None));
        }
        if params.context.starts_with(ACCEPTANCE_CHECK_PREFIX) {
            return Err(McpError::invalid_request(format!("context {:?} is reserved: {ACCEPTANCE_CHECK_PREFIX}* is written only by the platform's own validation of a declared scenario check", params.context), None));
        }
        let status = CheckStatus::parse(&params.status)
            .map_err(|_| McpError::invalid_request(format!("unknown status {:?} (expected queued, in_progress, or completed)", params.status), None))?;
        let conclusion = params
            .conclusion
            .as_deref()
            .map(CheckConclusion::parse)
            .transpose()
            .map_err(|_| McpError::invalid_request(format!("unknown conclusion {:?}", params.conclusion), None))?;
        if status == CheckStatus::Completed && conclusion.is_none() {
            return Err(McpError::invalid_request("conclusion is required when status is completed", None));
        }
        let annotations: Vec<NewAnnotation> = params.annotations.into_iter().map(|a| NewAnnotation { file_path: a.file, line: a.line, message: a.message }).collect();
        let check = self
            .check_runs
            .upsert_check_run(repo_id, &sha, &params.context, status, conclusion, params.details_json, params.target_url.as_deref(), &annotations)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to report check run: {e}"), None))?;
        let payload = serde_json::json!({
            "repo_id": repo_id.to_string(),
            "sha": sha.as_str(),
            "context": check.context,
            "conclusion": check.conclusion.map(|value| value.as_str()),
            "mr_id": params.mr_id.map(|id| id.to_string()),
            "agent_run_id": params.agent_run_id.map(|id| id.to_string()),
        });
        if check.status == CheckStatus::Completed {
            self.record_feedback_event(repo_id, "check-run-completed", &format!("{}:{}", sha, params.context), payload).await;
        }
        Ok(Json(CheckRunSummary::from(check)))
    }
}
