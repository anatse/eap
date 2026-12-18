//! The MCP gateway and the git smart-HTTP catch-all.

use crate::*;
use axum::routing::{get};
use axum::Router;

pub(super) fn routes(state: &AppState) -> Router<AppState> {
    Router::new()
        // 7A: the Agent Gateway MCP server (`crates/agentgw`) — a real
        // `tower::Service`, not an axum `Handler`, so it's mounted with
        // `route_service` rather than `get`/`post`. Its own auth (a PAT
        // Bearer token, read from the raw HTTP request inside the tool
        // handler) is independent of this router's `State<AppState>`
        // extractor, which is why the gateway is built directly from
        // `state`'s own fields here rather than needing state injected
        // per-request the way every other route above does.
        .route_service(
            "/mcp",
            agentgw::service({
                let mut gateway = agentgw::AgentGateway::new(
                state.db_pool.clone(),
                state.authorizer.clone(),
                state.metadata.clone(),
                state.spec.clone(),
                Arc::new(agentgw::ImpactAnalysis::new(state.authorizer.clone(), state.metadata.clone(), state.architecture.clone(), state.git_backend.clone())),
                state.git_backend.clone(),
                state.search_index.clone(),
                state.merge_requests.clone(),
                state.branch_protection.clone(),
                state.mr_reviews.clone(),
                state.commit_comments.clone(),
                state.code_intel.clone(),
                state.rationale_graph.clone(),
                state.embedder.clone(),
                state.vector_index.clone(),
                state.organizations.clone(),
                state.role_bindings.clone(),
                state.system_repositories.clone(),
                state.git_clone_base_url.clone(),
                state.kata_runtime_class.clone(),
                state.task_references.clone(),
                state.task_tracker.clone(),
                state.keycloak.clone(),
                state.validation_image_allowlist.clone(),
                state.check_runs.clone(),
                state.agent_tasks.clone(),
                state.agent_runs.clone(),
                state.context_packs.clone(),
                state.checkpoints.clone(),
                state.blob_store.clone(),
                std::sync::Arc::new(crate::agent_run_journal::ServerRunSecretMasker::new(state.clone())),
                Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
                state.mcp_gateway_enabled.clone(),
            )
            .with_rate_limit_config(state.mcp_rate_limit_config)
            .with_model_ledger(state.model_ledger.clone())
            .with_agent_run_budget_config(state.agent_run_budget_config)
            .with_agent_run_path_policy_config(state.agent_run_path_policy_config.clone())
            .with_agent_run_grant_ttl_seconds(state.agent_run_grant_ttl_seconds)
            // REQ-UVE-011 (EE-1 task 3.2, defect `21dcc54c`): the mounted
            // gateway answers mergeability from the server's own gate
            // evaluator, not from an input-gathering mirror.
            .with_authoritative_merge_gate(Arc::new(crate::merge_requests::ServerAuthoritativeMergeGate(state.clone())))
            .with_validation_job_runner_if(state.validation_job_runner.clone())
            .with_external_mcp_secret_resolver(Arc::new(crate::external_mcp::GatewaySecretResolver::new(
                state.db_pool.clone(), state.secret_store.clone(),
            )));
                gateway = gateway.with_model_catalog_write_service(Arc::new(crate::model_catalog_write::AppStateModelCatalogWrite::new(state.clone())));
                gateway = gateway.with_conversation_acceptance(Arc::new(crate::conversation_acceptance::AppStateConversationAcceptance::new(state.clone())));
                gateway.start_validation_dispatcher();
                gateway
            },
                state.mcp_allowed_hosts.clone(),
                state.mcp_session_keep_alive,
            ),
        )
        .route(
            "/{*path}",
            get(git_http::handler)
                .post(git_http::handler)
                // P4-3: found by hand while pushing a real, multi-megabyte
                // fixture -- `git_http::handler`'s own `body: Bytes`
                // extractor is subject to axum's *implicit* default body
                // limit (2 MiB, applied automatically, no opt-in needed)
                // unless overridden. Every push this whole codebase's own
                // test suite had exercised before was tiny enough that a
                // real-world-sized push had literally never been tried
                // against this route — a genuine git host rejecting any
                // push whose pack exceeds 2 MiB (a single modest binary
                // asset, easily) is a serious, previously-undiscovered
                // gap, not a hardening feature. 512 MiB, not unbounded:
                // `Bytes` buffers the *entire* body in memory before the
                // handler ever runs, so some real ceiling is still
                // deliberate DoS protection, not an oversight — 512 MiB
                // comfortably covers a real single push (matches PFIX-5's
                // own ~1 GiB+ bench-corpus scale for *history* depth, not
                // one push) while keeping a single request's worst-case
                // memory cost bounded and known.
                .route_layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
}
