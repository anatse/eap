//! Stopping a validation execution (durable-validation-runtime 2.4). One function does it for the MCP tool and the REST route of the
//! web page, so the rule is the same on both: a queued execution ends at once and its Check Run ends `cancelled`; a running one is
//! marked `cancelling` and its dispatcher deletes the Job and finishes it.

use crate::*;

/// The state the caller sees after asking for the end of an execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelledValidation {
    /// `cancelled` (ended now or before), `cancelling` (the dispatcher is stopping the Job), or the status it had already ended with.
    pub status: String,
}

pub async fn cancel_validation_execution(
    pool: &sqlx::PgPool,
    check_runs: &dyn metadata::CheckRunRepository,
    repo_id: RepoId,
    execution_id: Uuid,
) -> Result<CancelledValidation, common::Error> {
    let repository = metadata::PostgresValidationExecutionRepository::new(pool.clone());
    let view = repository.view_in_repo(repo_id, execution_id).await?;
    // Only the local runner polls for the mark; stopping a Jenkins build from here is not built, and saying `cancelling` would be a lie.
    if view.summary.runner != "local" && view.summary.status != "queued" {
        return Err(common::Error::InvalidInput(format!("a running execution of the {} runner cannot be cancelled", view.summary.runner)));
    }
    let outcome = repository.request_cancel(repo_id, execution_id).await?;
    let status = match &outcome {
        metadata::CancelOutcome::Cancelled => "cancelled".to_owned(),
        metadata::CancelOutcome::Cancelling => "cancelling".to_owned(),
        metadata::CancelOutcome::AlreadyFinished(status) => status.clone(),
    };
    if status == "cancelled" {
        let execution = repository.get(execution_id).await?;
        super::change_write::finish_queued_acceptance_workloads(pool, &execution.manifest, "cancelled")
            .await
            .map_err(|error| common::Error::Other(format!("failed to release cancelled acceptance reservations: {error}")))?;
    }
    if outcome == metadata::CancelOutcome::Cancelled {
        // Nobody leased it, so no dispatcher will report the end: the Check Run that said `queued` must not stay pending.
        let context: Option<String> = sqlx::query_scalar("SELECT manifest->>'check_context' FROM validation_execution WHERE id = $1")
            .bind(execution_id)
            .fetch_one(pool)
            .await
            .map_err(|error| common::Error::Other(format!("failed to read the check context of the execution: {error}")))?;
        let sha = common::Oid::new(view.summary.implementation_sha.clone()).map_err(|error| common::Error::Other(format!("stored sha is invalid: {error}")))?;
        if let Err(error) = check_runs
            .upsert_check_run(
                repo_id,
                &sha,
                context.as_deref().unwrap_or("agent/validate"),
                CheckStatus::Completed,
                Some(CheckConclusion::Cancelled),
                serde_json::json!({"execution_id": execution_id, "outcome": "cancelled"}),
                Some(&validation_target_url(repo_id, execution_id)),
                &[],
            )
            .await
        {
            tracing::warn!(%error, %execution_id, "failed to end the Check Run of a cancelled validation");
        }
    }
    Ok(CancelledValidation { status })
}

impl AgentGateway {
    pub(crate) async fn cancel_validation_impl(
        &self,
        params: CancelValidationParams,
        parts: http::request::Parts,
    ) -> Result<Json<CancelValidationOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "cancel_validation", path: None, resource_ref: "" }).await?;
        let cancelled = cancel_validation_execution(&self.db_pool, self.check_runs.as_ref(), repo_id, params.execution_id)
            .await
            .map_err(|error| match error {
                common::Error::NotFound(_) => McpError::invalid_params("no such validation execution in this repository", None),
                common::Error::InvalidInput(message) => McpError::invalid_request(message, None),
                other => McpError::internal_error(format!("failed to cancel the validation execution: {other}"), None),
            })?;
        Ok(Json(CancelValidationOutput { execution_id: params.execution_id, status: cancelled.status }))
    }
}
