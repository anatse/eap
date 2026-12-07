//! Finding what a tool names, and the error mapping of those lookups.

use crate::*;

impl AgentGateway {
    /// A branch/tag short name, a full `refs/heads/...` name, or a raw
    /// commit sha — resolved the same way `apps/server::browse::resolve_ref`
    /// already does (that function is `pub(crate)` to `apps/server`, so
    /// this is a small, deliberate duplication rather than a new public
    /// export from a crate that otherwise has no reason to expose it).
    /// An empty `rref` resolves to the repository's own real default
    /// branch via `resolve_head`.
    pub(crate) async fn resolve_ref(&self, repo_id: RepoId, rref: &str) -> Result<common::Oid, McpError> {
        let rref = if rref.is_empty() {
            match self.git_backend.resolve_head(repo_id).await {
                Ok(Some(branch)) => branch,
                Ok(None) => return Err(McpError::invalid_request("this repository has no commits yet (HEAD is unborn)", None)),
                Err(e) => return Err(McpError::internal_error(format!("failed to resolve HEAD: {e}"), None)),
            }
        } else {
            rref.to_string()
        };

        let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
        if rref.starts_with("refs/heads/") {
            return refs.iter().find(|item| item.name == rref).map(|item| item.target.clone())
                .ok_or_else(|| McpError::invalid_request(format!("branch {rref:?} does not exist"), None));
        }
        for candidate in [format!("refs/heads/{rref}"), format!("refs/tags/{rref}"), rref.clone()] {
            if let Some(r) = refs.iter().find(|r| r.name == candidate) {
                return Ok(r.target.clone());
            }
        }
        common::Oid::new(rref.clone()).map_err(|_| McpError::invalid_request(format!("{rref:?} is not a known ref or a valid oid"), None))
    }
    /// NF-22: fetches `mr_id` and confirms it actually belongs to
    /// `repo_id` — the same cross-tenant check
    /// `apps/server::merge_requests::get_owned` makes over REST (a
    /// caller with standing on *any* repo must not reach another repo's
    /// MR just by guessing an id).
    pub(crate) async fn owned_mr(&self, repo_id: RepoId, mr_id: Uuid) -> Result<MergeRequest, McpError> {
        let mr = self.merge_requests.get(mr_id).await.map_err(|e| match e {
            common::Error::NotFound(msg) => McpError::invalid_request(msg, None),
            e => McpError::internal_error(format!("failed to look up merge request: {e}"), None),
        })?;
        if mr.target_repo_id != repo_id {
            return Err(McpError::invalid_request(format!("merge request {mr_id} on repo {repo_id}"), None));
        }
        Ok(mr)
    }
    /// Backlog item 9's own `owned_mr` counterpart -- same reasoning:
    /// scope every task lookup to the `repo_id` the caller was actually
    /// authorized against, so a caller with standing on any repo can't
    /// reach another repo's task just by guessing its id.
    pub(crate) async fn owned_task(&self, repo_id: RepoId, task_id: Uuid) -> Result<AgentTask, McpError> {
        let task = self.agent_tasks.get(task_id).await.map_err(Self::map_task_error)?;
        if task.repo_id != repo_id {
            return Err(McpError::invalid_request(format!("task {task_id} on repo {repo_id}"), None));
        }
        Ok(task)
    }
    pub(crate) async fn owned_conversation(&self, repo_id: RepoId, session_id: Uuid) -> Result<ConversationSession, McpError> {
        let conversations = metadata::PostgresConversationRepository::new(self.db_pool.clone());
        let session = conversations.get_session(session_id).await.map_err(Self::map_conversation_error)?;
        if session.repo_id != repo_id {
            // Answered like a session that is not there: another repository's conversation is not told to exist.
            return Err(McpError::invalid_request(format!("conversation session {session_id} not found"), None));
        }
        Ok(session)
    }
    /// A conversation the caller may see (public-dialogs, REQ-DLG-018): the repository's, and either the caller's own, a public one, or -- for a
    /// run -- the one its task's proposal request names (a reviewer's run writes into the conversation of the person who asked). Anything else is
    /// answered as not found, so a private conversation's existence is not told. The rule itself is `ConversationSession::is_visible_to`; the
    /// run is the grant's own run, and the one the tool was given when it validated it.
    pub(crate) async fn visible_conversation(&self, claims: &Claims, repo_id: RepoId, session_id: Uuid, run_id: Option<Uuid>) -> Result<ConversationSession, McpError> {
        let session = self.owned_conversation(repo_id, session_id).await?;
        if session.is_visible_to(&claims.subject) {
            return Ok(session);
        }
        for run in [claims.agent_scope.agent_run_id, run_id].into_iter().flatten() {
            if self.run_carries_proposal_request(run, session_id).await? {
                return Ok(session);
            }
        }
        Err(McpError::invalid_request(format!("conversation session {session_id} not found"), None))
    }
    /// Park the exact proposal task that asked for clarification. This clears the active claim
    /// and publishes its blocked status so the human can answer and start a fresh proposal task.
    /// Replaying the input request is safe: an already-blocked task is a no-op.
    pub(crate) async fn block_proposal_task_for_input(&self, repo_id: RepoId, session_id: Uuid, run_id: Uuid, subject: &str) -> Result<(), McpError> {
        let run = self.agent_runs.get(run_id).await.map_err(Self::map_agent_run_error)?;
        if run.repo_id != repo_id || run.subject != subject {
            return Err(McpError::invalid_request("proposal run does not belong to this subject and repository", None));
        }
        let task_id = run.agent_task_id.ok_or_else(|| McpError::invalid_request("proposal run has no task", None))?;
        let request = metadata::conversation::proposal_request_for_task(&self.db_pool, task_id)
            .await.map_err(Self::map_conversation_error)?;
        if request.as_ref().map(|request| request.session_id) != Some(session_id) {
            return Err(McpError::invalid_request("proposal run does not carry a request for this conversation", None));
        }
        let task = self.owned_task(repo_id, task_id).await?;
        match task.status {
            AgentTaskStatus::InProgress => {
                let blocked = self.agent_tasks.block(task_id, subject).await.map_err(Self::map_task_error)?;
                self.publish_task_status_changed(&blocked, AgentTaskStatus::InProgress.as_str()).await;
            }
            AgentTaskStatus::Blocked => {}
            _ => return Err(McpError::invalid_request("proposal task is not active", None)),
        }
        Ok(())
    }
    /// Whether this run's own task is the proposal request of that session. A run writes into a
    /// conversation it does not own only through this link (`agent-authored-proposal`), never
    /// through anything it states about itself.
    pub(crate) async fn run_carries_proposal_request(&self, run_id: Uuid, session_id: Uuid) -> Result<bool, McpError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM conversation_proposal_request pr JOIN agent_run ar ON ar.agent_task_id = pr.agent_task_id WHERE ar.id = $1 AND pr.session_id = $2)",
        )
        .bind(run_id)
        .bind(session_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|e| McpError::internal_error(format!("failed to check the run's proposal request: {e}"), None))
    }
    /// Writes down what a run's own read tool just returned (`agent-authored-proposal`,
    /// REQ-AAP-005), so a proposal can be held to citing only what its run was given. Only a
    /// run-scoped grant belongs to a run; a person's or an unscoped token records nothing. A
    /// failure to record never fails the read.
    pub(crate) async fn note_run_sources(&self, claims: &Claims, tool: &str, kind: &str, references: Vec<String>) {
        let Some(run_id) = claims.agent_scope.agent_run_id else { return };
        for reference in references {
            if let Err(error) = sqlx::query("INSERT INTO agent_run_source (agent_run_id, kind, reference, tool) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING")
                .bind(run_id)
                .bind(kind)
                .bind(&reference)
                .bind(tool)
                .execute(&self.db_pool)
                .await
            {
                tracing::warn!(%error, %run_id, tool, "could not record a source the run read");
            }
        }
    }
    pub(crate) fn map_conversation_error(error: common::Error) -> McpError {
        match error {
            common::Error::NotFound(message) | common::Error::InvalidInput(message) | common::Error::Conflict(message) => McpError::invalid_request(message, None),
            other => McpError::internal_error(format!("conversation operation failed: {other}"), None),
        }
    }
    /// `common::Error` has no dedicated `NotFound`/`Conflict`-shaped MCP
    /// variant (see this crate's own existing tools, e.g. `owned_mr`
    /// above) -- both map to `invalid_request`, the convention every
    /// other tool in this file already follows.
    pub(crate) fn map_task_error(e: common::Error) -> McpError {
        match e {
            common::Error::NotFound(msg) | common::Error::Conflict(msg) => McpError::invalid_request(msg, None),
            e => McpError::internal_error(format!("agent task operation failed: {e}"), None),
        }
    }
    /// `agent-task-orchestration` task 2.1, MCP side of
    /// `apps/server::agent_tasks::validate_skill_tags` -- independent
    /// code, same crate-boundary reason as `map_task_error` above and
    /// every other duplicated helper in this file. Form only, never
    /// content (proposal п.3: no skill registry to validate a name
    /// against).
    pub(crate) fn validate_skill_tags(tags: &[String]) -> Result<(), McpError> {
        const MAX_SKILL_TAGS: usize = 20;
        // A Full Pin's `product-process-deployment:<uuid>@<version>` is 65 characters.
        const MAX_SKILL_TAG_LEN: usize = 80;
        if tags.len() > MAX_SKILL_TAGS {
            return Err(McpError::invalid_request(format!("skill_tags must not exceed {MAX_SKILL_TAGS} entries, got {}", tags.len()), None));
        }
        let mut seen = std::collections::HashSet::with_capacity(tags.len());
        for tag in tags {
            if tag.trim().is_empty() {
                return Err(McpError::invalid_request("skill_tags must not contain an empty (or whitespace-only) entry", None));
            }
            if tag.chars().count() > MAX_SKILL_TAG_LEN {
                return Err(McpError::invalid_request(format!("skill tag {tag:?} exceeds {MAX_SKILL_TAG_LEN} characters"), None));
            }
            if tag.contains('\n') || tag.contains('\r') {
                return Err(McpError::invalid_request(format!("skill tag {tag:?} must not contain a newline"), None));
            }
            if !seen.insert(tag.as_str()) {
                return Err(McpError::invalid_request(format!("skill tag {tag:?} is duplicated"), None));
            }
        }
        Ok(())
    }
    /// A branch's real current tip, by exact `refs/heads/{branch}` name
    /// — the same lookup `apps/server::merge_requests::resolve_branch_tip`
    /// makes (that function is `apps/server`-private; this crate can't
    /// call it, so [`Self::mr_diff_tips`] below mirrors its and
    /// `resolve_mr_diff_tips`'s logic directly instead, since both only
    /// ever need `GitBackend` and `MergeRequest`, both already available
    /// here).
    pub(crate) async fn resolve_branch_tip(&self, repo_id: RepoId, branch: &str) -> Result<common::Oid, McpError> {
        let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
        let ref_name = format!("refs/heads/{branch}");
        refs.into_iter().find(|r| r.name == ref_name).map(|r| r.target).ok_or_else(|| McpError::invalid_request(format!("branch {branch:?} does not exist in this repository"), None))
    }
    /// NF-22's own `get_diff` needs exactly the two tips
    /// `apps/server::merge_requests::resolve_mr_diff_tips` computes —
    /// mirrored here rather than re-derived naively (this task's own
    /// DoD is explicit about that): a **merged** MR's diff still shows
    /// its real, original two tips (read back off the recorded merge
    /// commit's own two parents), not whatever the target branch has
    /// moved on to since; an **open or closed** MR resolves both
    /// branches' real, live tips, importing the source's tip into the
    /// target's own object store first for a cross-fork MR.
    pub(crate) async fn mr_diff_tips(&self, target_repo_id: RepoId, mr: &MergeRequest, mr_id: Uuid) -> Result<(common::Oid, common::Oid), McpError> {
        if mr.status == MergeRequestStatus::Merged
            && let Some(merge_commit_oid) = &mr.merge_commit_oid
        {
            let commits = self
                .git_backend
                .commit_log_page(target_repo_id, merge_commit_oid.clone(), 1)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to look up the merge commit: {e}"), None))?;
            if let Some(merge_commit) = commits.into_iter().next()
                && let [target_tip, source_tip] = &merge_commit.parents[..]
            {
                return Ok((target_tip.clone(), source_tip.clone()));
            }
        }
        let target_tip = self.resolve_branch_tip(target_repo_id, &mr.target_branch).await?;
        let source_tip = if mr.source_repo_id == target_repo_id {
            self.resolve_branch_tip(mr.source_repo_id, &mr.source_branch).await?
        } else {
            let source_ref_name = format!("refs/heads/{}", mr.source_branch);
            let dest_ref = format!("refs/mr-source/{mr_id}");
            self.git_backend
                .import_ref(target_repo_id, mr.source_repo_id, &source_ref_name, &dest_ref)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to import the source branch: {e}"), None))?
        };
        Ok((target_tip, source_tip))
    }
}

#[cfg(test)]
mod skill_tag_length_tests {
    use super::*;

    /// ECI: a deployment pin names the deployment by its real UUID, so a valid
    /// Full Pin is 65 characters. The MCP form guard accepts it and keeps the
    /// cap at 80.
    #[test]
    fn a_uuid_deployment_pin_fits_and_the_cap_still_refuses_an_over_long_tag() {
        let pin = "product-process-deployment:35d1dfe1-facc-47f8-9bf3-1e8db708fbbd@2".to_string();
        assert_eq!(pin.chars().count(), 65);
        AgentGateway::validate_skill_tags(std::slice::from_ref(&pin)).unwrap();
        assert!(AgentGateway::validate_skill_tags(&["x".repeat(80)]).is_ok());
        assert!(AgentGateway::validate_skill_tags(&["x".repeat(81)]).is_err());
    }
}
