//! Agent tasks, runs, checkpoints, journals, managed job intents and the agent catalog.

use crate::*;
use axum::routing::{get, post, put};
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        // `repo-scoped-agent-path-policy` task 1.3 (REQ-AEP-002): the
        // repo-level override of the Agent Run path-glob sandbox
        // (`agent_run_path_policy.rs`), mirroring `branch_protection`'s own
        // read/write/clear shape above.
        .route(
            "/repos/{id}/agent-autonomy-policy",
            get(agent_autonomy_policy::get_repo)
                .put(agent_autonomy_policy::set_repo)
                .delete(agent_autonomy_policy::clear_repo),
        )
        .route(
            "/orgs/{id}/agent-autonomy-policy",
            put(agent_autonomy_policy::set_org).delete(agent_autonomy_policy::clear_org),
        )
        .route(
            "/repos/{id}/agent-run-path-policy",
            get(agent_run_path_policy::get_effective_policy)
                .put(agent_run_path_policy::set_repo_policy)
                .delete(agent_run_path_policy::clear_repo_policy),
        )
        .route(
            "/repos/{id}/rework-limit",
            get(rework_limit::get_limit).put(rework_limit::set_limit).delete(rework_limit::clear_limit),
        )
        .route(
            "/repos/{id}/validation-autostart",
            get(validation_autostart::get).put(validation_autostart::set).delete(validation_autostart::clear),
        )
        .route(
            "/repos/{id}/agent-run-action-budget",
            get(agent_run_action_budget::get_repo_overrides)
                .put(agent_run_action_budget::set_repo_overrides)
                .delete(agent_run_action_budget::clear_repo_overrides),
        )
        // Backlog item 9: the agent task queue (`agent_tasks.rs`) -- the
        // human/UI-facing mirror of `crates/agentgw`'s own
        // list_open_tasks/claim_task/release_task/complete_task/create_task
        // MCP tools, same `state.agent_tasks` trait object either way.
        .route("/repos/{id}/tasks", get(agent_tasks::list_tasks).post(agent_tasks::create_task))
        .route(
            "/repos/{id}/tasks/{task_id}",
            get(agent_tasks::get_task).patch(agent_tasks::patch_task).delete(agent_tasks::delete_task),
        )
        .route("/repos/{id}/tasks/{task_id}/claim", post(agent_tasks::claim_task))
        .route("/repos/{id}/tasks/{task_id}/release", post(agent_tasks::release_task))
        .route("/repos/{id}/tasks/{task_id}/complete", post(agent_tasks::complete_task))
        .route("/repos/{id}/tasks/{task_id}/execution-release", post(agent_tasks::release_task_execution))
        .route("/repos/{id}/tasks/{task_id}/execution-hold", post(agent_tasks::hold_task_execution))
        .route("/repos/{id}/repository-changes/{change_id}/execution-release", post(agent_tasks::release_change_execution))
        .route("/repos/{id}/repository-changes/{change_id}/execution-hold", post(agent_tasks::hold_change_execution))
        .route("/repos/{id}/tasks/{task_id}/cancel", post(agent_tasks::cancel_task))
        .route("/repos/{id}/tasks/{task_id}/reopen", post(agent_tasks::reopen_task))
        .route("/repos/{id}/tasks/{task_id}/recoveries", post(agent_task_recovery::request_recovery))
        .route("/repos/{id}/tasks/{task_id}/recoveries/{recovery_id}/status", post(agent_task_recovery::set_recovery_status))
        .route("/repos/{id}/tasks/{task_id}/recoveries/{recovery_id}/confirmation", post(agent_task_recovery::confirm_recovery))
        .route("/managed-task-recoveries/due", get(agent_task_recovery::list_due))
        // `agent-task-orchestration` task 1.3 (REQ-AEP-004): the
        // dependency graph's REST surface, cross-repository by design.
        .route(
            "/repos/{id}/tasks/{task_id}/dependencies",
            get(agent_tasks::list_task_blockers).post(agent_tasks::add_task_dependency),
        )
        .route(
            "/repos/{id}/tasks/{task_id}/dependencies/{blocking_task_id}",
            axum::routing::delete(agent_tasks::remove_task_dependency),
        )
        .route("/repos/{id}/tasks/{task_id}/blocked", get(agent_tasks::list_task_blocked))
        .route("/repos/{id}/tasks/{task_id}/attempts", get(agent_tasks::list_task_attempts))
        .route("/repos/{id}/tasks/{task_id}/history", get(agent_tasks::get_task_history))
        .route("/repos/{id}/tasks/{task_id}/diagnostics", get(agent_tasks::get_task_diagnostics))
        .route("/repos/{id}/agent-runs", get(agent_runs::list_agent_runs).post(agent_runs::create_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/model-requests/admit", post(agent_runs::admit_deployment_model_request))
        .route("/agent-catalog", get(agent_catalog::get))
        .route("/orgs/{id}/agent-run-journal", get(agent_runs::get_journal_settings).put(agent_runs::put_journal_settings))
        .route("/orgs/{id}/dynamic-parameters", get(agent_runs::list_dynamic_parameters))
        .route("/orgs/{id}/dynamic-parameters/{key}", put(agent_runs::put_dynamic_parameter))
        .route("/orgs/{id}/agent-run-journal/entries", axum::routing::delete(agent_runs::delete_journals))
        .route("/repos/{id}/managed-job-intents", post(managed_job_intents::reserve))
        .route("/repos/{id}/tasks/{task_id}/dispatch-evaluation", post(managed_job_intents::record_dispatch_evaluation).get(managed_job_intents::get_dispatch_evaluation))
        .route("/repos/{id}/tasks/{task_id}/start-diagnostics", post(managed_job_intents::record_start_diagnostic))
        .route("/repos/{id}/managed-job-intents/{intent_id}", post(managed_job_intents::update))
        .route("/repos/{id}/managed-job-intents/{intent_id}/lease", post(managed_job_intents::acquire_lease))
        .route("/repos/{id}/managed-job-intents/{intent_id}/retry", post(managed_job_intents::reserve_retry))
        .route("/repos/{id}/managed-job-retries/{retry_id}", post(managed_job_intents::update_retry))
        .route("/managed-job-intents/due", get(managed_job_intents::list_due))
        .route("/managed-job-intents/undispatched-tasks", get(managed_job_intents::list_undispatched))
        .route("/managed-job-retries/due", get(managed_job_intents::list_due_retries))
        .route("/repos/{id}/tasks/{task_id}/resume-wait", post(managed_job_intents::resume_wait))
        // `repo-scoped-agent-path-policy` task 1.4 (REQ-AEP-003): the
        // repo-wide approvals inbox, registered before `{run_id}` below so
        // the literal `policy-evaluations` segment is never captured as one.
        .route("/repos/{id}/agent-runs/policy-evaluations/pending", get(agent_runs::list_pending_agent_run_policy_evaluations))
        .route("/repos/{id}/agent-runs/{run_id}", get(agent_runs::get_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/context-pack", get(agent_runs::get_agent_run_context_pack))
        .route("/repos/{id}/agent-tasks/{task_id}/compiled-context", get(agent_runs::get_compiled_context))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints", get(agent_checkpoints::list_checkpoints).post(agent_checkpoints::create_checkpoint))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}", get(agent_checkpoints::get_checkpoint))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume", post(agent_checkpoints::resume_checkpoint))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/request-recovery", post(agent_checkpoints::request_recovery))
        // agent-work-continuity tasks 2.5/2.6 (REQ-AWC-005/006): external-operation journal + bounded reconciliation.
        .route("/repos/{id}/deployment-secret-refs", get(deployment_secrets::list).post(deployment_secrets::upsert))
        .route("/repos/{id}/external-operations", post(external_operations::record_intent))
        .route("/repos/{id}/external-operations/{operation_id}", get(external_operations::get_operation))
        .route("/repos/{id}/external-operations/{operation_id}/submitted", post(external_operations::mark_submitted))
        .route("/repos/{id}/external-operations/{operation_id}/callback", post(external_operations::callback))
        .route("/repos/{id}/external-operations/{operation_id}/wait", post(external_operations::wait))
        .route("/repos/{id}/external-operations/{operation_id}/reconcile-result", post(external_operations::reconcile_result))
        .route("/repos/{id}/external-operations/{operation_id}/cancel", post(external_operations::cancel))
        // Deliberately not repo-scoped -- see this module's own doc for why (same shape /cluster/nodes already uses).
        .route("/external-operations/due", get(external_operations::list_due))
        .route("/repos/{id}/verification-leases", get(verification_lease::list_leases).post(verification_lease::request_lease))
        .route("/repos/{id}/verification-leases/{lease_id}/release", post(verification_lease::release_lease))
            .route("/repos/{id}/execution-plans/{plan_id}/dev-verifications", post(dev_verification::start))
            .route("/repos/{id}/execution-plans/{plan_id}/dev-verifications/{operation_id}", get(dev_verification::status))
        .route("/repos/{id}/agent-runs/{run_id}/feedback", get(agent_runs::get_agent_run_feedback))
        .route("/repos/{id}/agent-runs/{run_id}/policy-evaluations", get(agent_runs::get_agent_run_policy_evaluations))
        .route("/repos/{id}/agent-runs/{run_id}/policy-approvals", post(agent_runs::approve_agent_run_policy))
        .route("/repos/{id}/agent-runs/{run_id}/transition", post(agent_runs::transition_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/advisor-consultations", post(agent_runs::take_advisor_consultation_handler))
        .route("/repos/{id}/agent-runs/{run_id}/events", get(agent_runs::list_run_events).post(agent_runs::record_run_event))
        .route("/repos/{id}/agent-runs/{run_id}/journal-state", put(agent_run_journal::put_gap))
        .route("/repos/{id}/agent-runs/{run_id}/journal", get(agent_run_journal::get_journal))
        .route("/repos/{id}/agent-runs/{run_id}/journal/{seq}", put(agent_run_journal::put_entry).layer(axum::extract::DefaultBodyLimit::max(agent_run_journal::MAX_REQUEST_BYTES)))
        .route("/repos/{id}/agent-runs/{run_id}/usage", post(agent_runs::record_deployment_usage))
        // Phase 7, 7E: the Agent Gateway's own provenance ledger, over
        // REST (`agent_activity.rs`) — the same `agent_provenance` rows
        // `list_agent_activity` (MCP) reads, now visible from the web UI.
        .route("/repos/{id}/agent-activity", get(agent_activity::list_agent_activity))
        // durable-validation-runtime REQ-VAL-002: the validation Jobs of a repository, readable by a person (`validation_executions.rs`).
        .route("/repos/{id}/validation-executions", get(validation_executions::list))
        .route("/repos/{id}/validation-executions/{execution_id}", get(validation_executions::get))
        .route("/repos/{id}/validation-executions/{execution_id}/cancel", post(validation_executions::cancel))
        .route("/repos/{id}/merge-requests/{mr_id}/validation-executions", get(validation_executions::list_for_merge_request))
        // NF-20: real MCP tool enumeration over plain REST (`agent_tools.rs`).
        .route("/agent-tools", get(agent_tools::list_agent_tools))
}
