//! Specification, product processes, architecture and impact analysis.

use crate::*;
use axum::routing::{get, post, put};
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        // Phase 8, 8a-7: the stored architecture.yaml projection, three-tier read.
        .route("/repos/{id}/architecture", get(architecture_api::get_architecture))
        // Phase 9g: factual architecture-binding and .gitmodules impact read.
        .route("/repos/{id}/impact", get(impact_analysis::get_impact))
        // Phase 8, 8b: web-editor write path, proposing a new architecture.yaml through a real MR.
        .route("/repos/{id}/architecture/edits", post(architecture_edit::propose_architecture_edit))
        // Real user feedback: environments[].sources[] editable from within the architecture page too.
        .route("/repos/{id}/architecture/sources/edit", post(architecture_edit::propose_source_edit))
        // Phase 9, 9a-5: the stored OpenSpec projection -- health plus the capability/finding list.
        .route("/repos/{id}/spec", get(spec_api::get_spec))
        // spec-consolidation: read-only preview of moving this repository's own
        // openspec/specs into its System. It writes nothing.
        .route("/repos/{id}/spec/consolidation-preview", get(spec_api::get_consolidation_preview))
        // Product-process definitions are read from the Git importer projection.
        .route("/repos/{id}/product-processes", get(spec_api::get_product_processes))
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions",
            get(spec_api::list_product_process_executions).post(spec_api::start_product_process_execution),
        )
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions/{execution_id}/discovery-results",
            post(spec_api::record_product_process_discovery_result),
        )
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions/{execution_id}/transitions/{transition_id}/explanation",
            get(spec_api::explain_product_process_transition),
        )
        .route("/repos/{id}/changes/{change_id}/release-explanation", get(spec_api::explain_change_release))
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions/{execution_id}/commands",
            post(spec_api::command_product_process_execution),
        )
        .route("/repos/{id}/tasks/{task_id}/product-process-execution", post(spec_api::attach_task_to_product_process_execution))
        .route(
            "/repos/{id}/product-process-executions/pausing",
            get(spec_api::list_pausing_product_process_executions),
        )
        .route(
            "/repos/{id}/product-process-executions/{execution_id}/pause-confirmation",
            post(spec_api::confirm_product_process_pause),
        )
        .route(
            "/product-process-executions/cancelling-work",
            get(spec_api::list_product_process_cancellation_work),
        )
        .route(
            "/repos/{id}/product-process-executions/{execution_id}/cancellation-confirmation",
            post(spec_api::confirm_product_process_cancellation),
        )
        // add-working-agreement-tool 1.5: this repository's own working
        // agreement (openspec/config.yaml), same source as the
        // get_working_agreement MCP tool.
        .route("/repos/{id}/working-agreement", get(spec_api::get_working_agreement))
        // add-working-agreement-tool 1.11: replace this repository's own
        // platform-side working-agreement declaration (the channel for a
        // repo without openspec/config.yaml).
        .route("/repos/{id}/working-agreement/declaration", put(spec_api::put_repo_working_agreement_declaration))
        .route("/orgs/{id}/working-agreement/declaration", put(spec_api::put_org_working_agreement_declaration))
        // Phase 9 UX: expose whether the asynchronous projection is still
        // catching up with the repository's default branch.
        .route("/repos/{id}/spec/status", get(spec_api::get_spec_status))
        // One capability, with its requirements and their scenarios in position order.
        .route("/repos/{id}/spec/capabilities/{key}", get(spec_api::get_spec_capability))
        // One requirement by its stable or provisional id, with its owning capability.
        .route("/repos/{id}/spec/requirements/{requirement_key}", get(spec_api::get_spec_requirement))
        // Phase 9, 9b-1b: System-level OpenSpec changes. The change
        // projection is read by System/slug because an archived directory's
        // date prefix is metadata, not identity.
        .route("/systems/{id}/spec/changes", get(spec_api::get_spec_changes))
        .route("/systems/{id}/spec/changes/{slug}", get(spec_api::get_spec_change))
        .route("/systems/{id}/spec/changes/{slug}/tasks", get(spec_api::get_spec_change_tasks))
        .route("/systems/{id}/spec/changes/{slug}/work-graph", get(spec_api::get_work_graph))
        .route("/systems/{id}/spec/changes/{slug}/set", get(spec_api::get_change_set))
        .route("/systems/{id}/spec/trace", get(crate::spec_trace::get_spec_trace))
        .route("/systems/{id}/spec/changes/{slug}/snapshot", get(spec_api::preview_spec_change_snapshot).post(spec_api::create_spec_change_snapshot))
        .route("/systems/{id}/spec/changes/{slug}/target", post(spec_api::confirm_spec_change_target))
        .route("/systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt", post(spec_api::adopt_spec_change))
        .route(
            "/systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adoption-preview",
            get(spec_api::preview_spec_change_adoption),
        )
        // Backlog item 6 (tasks/impove_05_09.md): task 1.7's own
        // `merge_change_set` was fully implemented and documented in
        // openapi.yaml (`mergeChangeSet`) but never actually registered
        // as a route -- a real gap only clippy's dead-code lint surfaced,
        // once this crate's own compile chain could finally reach this
        // far (see `main.rs`'s own test-module doc for why it couldn't
        // before).
        .route("/systems/{id}/spec/changes/{slug}/workspaces/{workspace_id}/merge", post(spec_api::merge_change_set))
        .route("/systems/{id}/spec/changes/{slug}/set/merge", post(spec_api::merge_traced_set))
        // Phase 9, 9a-6: platform-allocated, immutable requirement ids (D4/D5).
        .route("/systems/{id}/spec/requirement-ids", post(spec_api::allocate_requirement_ids))
}
