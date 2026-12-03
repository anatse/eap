//! Provenance, feedback and the task events the tools publish.

use crate::*;

impl AgentGateway {
    /// Records one row in `agent_provenance` (7E, `ARCHITECTURE.md`
    /// §4.13's Provenance & Outcome Ledger) — best-effort: the real git/MR
    /// action this call follows has already succeeded by the time this
    /// runs, so a provenance-write failure is logged, not propagated as
    /// the overall tool call's own failure.
    ///
    /// `outcome` is `None` for `propose_file_change`/`open_merge_request`/
    /// `record_decision` — their real outcome (merged? reverted? an
    /// incident?) is a genuine future event this call can't know yet;
    /// wiring a real update into `apps/server::merge_requests`'s
    /// merge/close handlers is real, separate, deferred scope (this
    /// phase's own entry survey already named it), not attempted here.
    /// `validate_proposed_change` is different — found live, 2026-08-16,
    /// while the user asked to actually *see* a 7F run: unlike the other
    /// three tools it already knows its own real `succeeded`/`outcome`
    /// synchronously, in the same call, so leaving `outcome` unset for it
    /// too was a real, avoidable gap, not the same "genuinely unknown yet"
    /// case — this is what closes it, not a schema change.
    /// NF-4 (`tasks/new_features_plan.md`): `meta` carries the three
    /// attribution fields `ARCHITECTURE.md` §4.13 already named and
    /// `agent_provenance` never recorded until now -- see
    /// [`ProvenanceMeta`]'s own doc for where each one really comes from.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_provenance(
        &self,
        repo_id: RepoId,
        subject: &str,
        kind: auth::pat::TokenKind,
        action: &str,
        resource_ref: &str,
        outcome: Option<&str>,
        meta: &ProvenanceMeta,
    ) {
        let kind_str = match kind {
            auth::pat::TokenKind::Human => "human",
            auth::pat::TokenKind::Agent => "agent",
        };
        let outcome_at = outcome.map(|_| chrono::Utc::now());
        if let Err(e) = sqlx::query(
            "INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, outcome, outcome_at, model_id, session_id, prompt_hash, repository_change_id, agent_task_id, commit_sha, merge_request_id, agent_run_id, trace_policy_source, previous_commit_sha, merge_parent_sha) \
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
        )
        .bind(repo_id.as_uuid())
        .bind(subject)
        .bind(kind_str)
        .bind(action)
        .bind(resource_ref)
        .bind(outcome)
        .bind(outcome_at)
        .bind(&meta.model_id)
        .bind(&meta.session_id)
        .bind(&meta.prompt_hash)
        .bind(meta.repository_change_id)
        .bind(meta.agent_task_id)
        .bind(&meta.commit_sha)
        .bind(meta.merge_request_id)
        .bind(meta.agent_run_id)
        .bind(&meta.trace_policy_source)
        .bind(&meta.previous_commit_sha)
        .bind(&meta.merge_parent_sha)
        .execute(&self.db_pool)
        .await
        {
            tracing::error!(error = %e, repo_id = %repo_id, action, resource_ref, "failed to record agent provenance");
        }

        // NF-19: a real domain event alongside the `agent_provenance` row
        // above -- every call site already has everything this needs.
        // Best-effort, same "the action already happened" reasoning the
        // `agent_provenance` write itself follows.
        if let Err(e) = self.mcp_audit.publish_tool_call(repo_id, subject, action, resource_ref, outcome).await {
            tracing::error!(error = %e, repo_id = %repo_id, action, resource_ref, "failed to publish the mcp-tool-call event");
        }
    }
    /// Publishes a corrective-feedback event through the same transactional
    /// outbox used by REST handlers. Keeping this tiny writer here lets MCP
    /// reviews/checks participate in the same Agent Run feedback loop without
    /// making the gateway depend on the server crate.
    pub(crate) async fn record_feedback_event(&self, repo_id: RepoId, topic: &str, key: &str, payload: serde_json::Value) {
        if let Err(error) = sqlx::query("INSERT INTO outbox (repo_id, topic, event_key, payload) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid())
            .bind(topic)
            .bind(key)
            .bind(payload)
            .execute(&self.db_pool)
            .await
        {
            tracing::error!(%error, %repo_id, %key, "failed to record MCP feedback event in the outbox");
        }
    }
    /// task-webhooks (REQ-TWH-002/003): publishes `task-status-changed`
    /// through the same generic outbox writer as `record_feedback_event`
    /// above -- built independently from `apps/server::events::
    /// TaskStatusChanged`'s own construction (same field shape, no shared
    /// code) for the identical crate-boundary reason that doc already
    /// gives: this crate cannot depend on `apps/server`.
    pub(crate) async fn publish_task_status_changed(&self, task: &metadata::AgentTask, old_status: &str) {
        let openspec = match task.spec_change_task_id {
            Some(sct_id) => self.resolve_openspec_linkage(sct_id).await,
            None => None,
        };
        let payload = serde_json::json!({
            "task_id": task.id.to_string(),
            "repo_id": task.repo_id.as_uuid().to_string(),
            "title": task.title,
            "old_status": old_status,
            "new_status": task.status.as_str(),
            "claimed_by": task.claimed_by,
            "skill_tags": task.skill_tags,
            "occurred_at": task.updated_at.to_rfc3339(),
            "openspec": openspec,
            "coding_ready": task.spec_change_task_id.is_some() || task.merge_request_id.is_some(),
        });
        self.record_feedback_event(task.repo_id, "task-status-changed", &task.id.to_string(), payload).await;
    }
    /// Creates the single active follow-up task for feedback on one MR.
    /// Deduplication is performed atomically by the metadata repository so
    /// REST and MCP feedback races have the same result.
    pub(crate) async fn create_review_follow_up_task(&self, mr: &MergeRequest) -> Result<(), McpError> {
        if let Some(task) = self
            .agent_tasks
            .create_review_follow_up(mr.target_repo_id, mr.id, &mr.author_subject)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to create review follow-up task: {e}"), None))?
        {
            self.publish_task_status_changed(&task, "created").await;
        }
        Ok(())
    }
    /// `agent-task-orchestration` task 1.2 (REQ-AEP-005), MCP side of the
    /// same wiring `apps/server::agent_tasks::announce_unblocked_dependents`
    /// does for REST -- independent code, same crate-boundary reason as
    /// `publish_task_status_changed` above. `old_status` is always
    /// `Blocked`, the only state `unblock_dependents` transitions out of.
    pub(crate) async fn announce_unblocked_dependents(&self, blocking: Uuid) {
        match self.agent_tasks.unblock_dependents(blocking).await {
            Ok(opened) => {
                for task in &opened {
                    self.publish_task_status_changed(task, metadata::AgentTaskStatus::Blocked.as_str()).await;
                }
            }
            Err(e) => tracing::error!(error = %e, task_id = %blocking, "failed to unblock dependents of a completed task"),
        }
    }
}
