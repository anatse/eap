//! The tests of the server: one file per domain, helpers shared by several of
//! them in `support`.

use super::*;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use common::RepoId;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

mod support;
pub(crate) use support::*;

mod access_tests;
mod boot_tests;
mod agent_runs_tests;
mod agent_task_lifecycle;
mod agent_tasks_tests;
mod checks_review_tests;
mod code_intelligence_tests;
mod conversations_tests;
mod events_attribution_tests;
mod external_mcp_tests;
mod explore_search_tests;
mod knowledge_store_tests;
mod compile_context_tests;
mod evidence_graph_tests;
mod compile_leak_tests;
mod images_journal_tests;
mod mcp_tools_tests;
mod model_admission_tests;
mod model_quota_workers_tests;
mod model_quota_recovery_tests;
mod model_quota_ack_tests;
mod model_quota_setting_tests;
mod model_core_parity_tests;
mod model_catalog_write_service_tests;
mod model_catalog_agent_boundary_tests;
mod model_gateway_probe_tests;
mod model_gateway_observations_tests;
mod model_gateway_shadow_worker_tests;
mod model_gateway_quota_tests;
mod openapi_contract_tests;
mod models_deployments_tests;
mod product_process_tests;
mod product_process_requires_tests;
mod proposals_tests;
mod release_lifecycle;
mod rest_browse_tests;
mod route_golden_tests;
mod routes_tests;
mod spec_task_fields_tests;
mod task_binding_adoption_tests;
mod change_set_from_trace_tests;
mod spec_trace_tests;
mod spec_adoption_preview_tests;
mod system_repositories_tests;
