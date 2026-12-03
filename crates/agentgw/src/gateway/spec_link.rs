//! Linking a write to the OpenSpec change and task that carry it.

use crate::*;

impl AgentGateway {
    /// Resolves the same identifying info `RepoSpecPage.tsx` already
    /// shows from the spec side (REQ-TWH-003) -- change slug plus the
    /// originating requirement line's own section/number/text, not a
    /// bare id a receiver would otherwise have to resolve itself.
    pub(crate) async fn resolve_openspec_linkage(&self, spec_change_task_id: Uuid) -> Option<serde_json::Value> {
        let row: Option<(String, Option<String>, Option<String>, String)> = sqlx::query_as(
            "SELECT sc.slug, sct.section, sct.number, sct.text \
             FROM spec_change_task sct JOIN spec_change sc ON sc.id = sct.spec_change_id \
             WHERE sct.id = $1",
        )
        .bind(spec_change_task_id)
        .fetch_optional(&self.db_pool)
        .await
        .ok()
        .flatten();
        row.map(|(change_slug, section, number, text)| {
            serde_json::json!({ "change_slug": change_slug, "section": section, "number": number, "text": text })
        })
    }
    /// Validates the optional specification origin supplied by a write tool.
    /// Both ids are required together and must already be the adopted pair
    /// for this repository; callers cannot attach an unrelated task merely
    /// by knowing a UUID.
    pub(crate) async fn validate_artifact_trace(&self, repo_id: RepoId, repository_change_id: Option<Uuid>, agent_task_id: Option<Uuid>) -> Result<(), McpError> {
        match (repository_change_id, agent_task_id) {
            (None, None) => Ok(()),
            (Some(_), None) | (None, Some(_)) => Err(McpError::invalid_request(
                "repository_change_id and agent_task_id must be supplied together",
                None,
            )),
            (Some(repository_change_id), Some(agent_task_id)) => {
                let change: Option<(Uuid, String)> = sqlx::query_as("SELECT repo_id, kind FROM repository_change WHERE id = $1")
                    .bind(repository_change_id)
                    .fetch_optional(&self.db_pool)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to validate repository change: {e}"), None))?;
                let Some((change_repo, kind)) = change else {
                    return Err(McpError::invalid_request("repository_change_id is not a known repository change", None));
                };
                if change_repo != repo_id.as_uuid() {
                    return Err(McpError::invalid_request("repository_change_id is not scoped to this repository", None));
                }
                let task = self
                    .agent_tasks
                    .get(agent_task_id)
                    .await
                    .map_err(|e| McpError::invalid_request(format!("agent_task_id is not a readable task: {e}"), None))?;
                if task.repo_id != repo_id || task.repository_change_id != Some(repository_change_id) {
                    return Err(McpError::invalid_request("agent_task_id is not a task of repository_change_id", None));
                }
                // A spec-kind change's task must be an adopted spec task; an
                // operations-kind change's task must be a plain ad-hoc item
                // (`agent-writes-carry-their-trace` REQ-AGENT-SDD-036).
                match kind.as_str() {
                    "operations" if task.spec_change_task_id.is_some() => {
                        return Err(McpError::invalid_request("agent_task_id is an adopted spec task, not an operations item", None));
                    }
                    "operations" => {}
                    _ if task.spec_change_task_id.is_none() => {
                        return Err(McpError::invalid_request("agent_task_id is not the adopted task for repository_change_id", None));
                    }
                    _ => {}
                }
                Ok(())
            }
        }
    }
    /// `agent-writes-carry-their-trace` (REQ-AGENT-SDD-035/038): an
    /// agent-token repository write must be attributed to an Agent Run and
    /// an adopted task when this repository's effective
    /// `agent_write_trace_policy` requires it (the default). A human-token
    /// write is never affected. Runs *after* `validate_agent_run` and
    /// `validate_artifact_trace`, so a malformed run id or task pair is
    /// reported by those first; this only catches an *absent* trace.
    /// Returns the resolved policy source for the provenance row, so a
    /// repository that turned the requirement off is visible in the audit
    /// trail rather than silently absent.
    pub(crate) async fn enforce_agent_write_trace(
        &self,
        repo_id: RepoId,
        kind: auth::pat::TokenKind,
        agent_run_id: Option<Uuid>,
        repository_change_id: Option<Uuid>,
        agent_task_id: Option<Uuid>,
    ) -> Result<Option<String>, McpError> {
        if !matches!(kind, auth::pat::TokenKind::Agent) {
            return Ok(None);
        }
        let policy = metadata::PostgresAgentWriteTracePolicyRepository::new(self.db_pool.clone())
            .resolve_for(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to resolve the agent-write trace policy: {e}"), None))?;
        let source = Some(policy.source.as_str().to_string());
        if !policy.required {
            return Ok(source);
        }
        if agent_run_id.is_none() {
            return Err(McpError::invalid_request(
                "this repository requires an agent write to be attributed to an Agent Run -- open one with create_agent_run and pass its agent_run_id",
                None,
            ));
        }
        if repository_change_id.is_none() || agent_task_id.is_none() {
            return Err(McpError::invalid_request(
                "this repository requires an agent write to name its adopted task -- pass repository_change_id and agent_task_id for the task this Agent Run is working",
                None,
            ));
        }
        Ok(source)
    }
}
