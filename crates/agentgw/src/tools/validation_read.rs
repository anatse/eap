//! The bodies of the tools that read a validation execution (durable-validation-runtime REQ-VAL-002): authorize like every read of
//! a repository, then shape what `metadata::PostgresValidationExecutionRepository` stores. The manifest, the Job identity and the
//! clone URL are never part of the answer.

use crate::*;

const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 200;

fn item(summary: metadata::ValidationExecutionSummary) -> ValidationExecutionItem {
    ValidationExecutionItem {
        execution_id: summary.id,
        implementation_sha: summary.implementation_sha,
        agent_run_id: summary.agent_run_id,
        runner: summary.runner,
        status: summary.status,
        stage: summary.stage,
        current_task_id: summary.current_task_id,
        created_at: summary.created_at,
        started_at: summary.started_at,
        finished_at: summary.finished_at,
        deadline_at: summary.deadline_at,
    }
}

/// The stored log as a reader gets it: credentials masked first, then cut to the one byte limit every validation log obeys.
pub(crate) fn readable_validation_logs(stored: &str) -> (String, bool) {
    static CREDENTIAL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"pat_[0-9A-Za-z-]+_[0-9a-f]{16,}|://[^/@\s]+@").expect("a valid credential pattern"));
    let masked = CREDENTIAL
        .replace_all(stored, |captures: &regex::Captures| if captures[0].starts_with("://") { "://[REDACTED]@".to_owned() } else { "[REDACTED]".to_owned() })
        .into_owned();
    let truncated = masked.len() > VALIDATION_LOG_BYTE_LIMIT;
    (truncate_validation_logs(masked, VALIDATION_LOG_BYTE_LIMIT), truncated)
}

impl AgentGateway {
    pub(crate) async fn list_validation_executions_impl(
        &self,
        params: ListValidationExecutionsParams,
        parts: http::request::Parts,
    ) -> Result<Json<ListValidationExecutionsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "list_validation_executions", path: None, resource_ref: "" }).await?;
        let rows = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone())
            .list_in_repo(repo_id, params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT))
            .await
            .map_err(|error| McpError::internal_error(format!("failed to list validation executions: {error}"), None))?;
        Ok(Json(ListValidationExecutionsOutput { executions: rows.into_iter().map(item).collect() }))
    }

    pub(crate) async fn get_validation_execution_impl(
        &self,
        params: GetValidationExecutionParams,
        parts: http::request::Parts,
    ) -> Result<Json<GetValidationExecutionOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_validation_execution", path: None, resource_ref: "" }).await?;
        let view = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone())
            .view_in_repo(repo_id, params.execution_id)
            .await
            .map_err(|error| match error {
                common::Error::NotFound(_) => McpError::invalid_params("no such validation execution in this repository", None),
                other => McpError::internal_error(format!("failed to read the validation execution: {other}"), None),
            })?;
        let (logs, logs_truncated) = readable_validation_logs(&view.logs);
        Ok(Json(GetValidationExecutionOutput { execution: item(view.summary), logs, logs_truncated }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_in_a_stored_log_is_masked_when_the_log_is_read() {
        let stored = "fetch https://git:pat_0f0f0f0f-0000-0000-0000-000000000000_0123456789abcdef0123456789abcdef@host/repo.git\nTOKEN=pat_aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee_deadbeefdeadbeefdeadbeef end";
        let (logs, truncated) = readable_validation_logs(stored);

        assert!(!logs.contains("pat_"), "a personal token stayed readable: {logs}");
        assert!(!logs.contains("git:"), "the userinfo of a clone URL stayed readable: {logs}");
        assert!(logs.contains("[REDACTED]") && logs.contains("host/repo.git") && logs.ends_with(" end"));
        assert!(!truncated);
    }

    #[test]
    fn a_long_stored_log_is_cut_to_the_byte_limit_and_says_so() {
        let stored = format!("TASK_RESULT id=a type=test status=success exit_code=0 ts=1\n{}", "x".repeat(2 * VALIDATION_LOG_BYTE_LIMIT));
        let (logs, truncated) = readable_validation_logs(&stored);

        assert!(truncated);
        assert!(logs.len() <= VALIDATION_LOG_BYTE_LIMIT);
    }
}
