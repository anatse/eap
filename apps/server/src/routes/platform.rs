//! Health, metrics, build info, cluster status and the statistics of a period.

use crate::*;
use axum::routing::{get};
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/build-info", get(build_info))
        .route("/metrics", get(availability::metrics))
        // P3-4: real cluster membership, on demand (`cluster_membership.rs`).
        .route("/cluster/nodes", get(cluster_membership::list_nodes))
        // Task 2.2 / `REQ-OPS-007`: this node's aggregate startup-backfill
        // state. Registered next to `/cluster/nodes` because that is this
        // codebase's one existing operator-facing diagnostic namespace --
        // but unlike its neighbour it answers for the process that served
        // the request, not the cluster; see `backfill_status`'s module doc.
        .route("/cluster/backfills", get(backfill_status::get_backfill_status))
        // `stats-dashboard` REQ-SDB-001/002: the statistics of a period for a node or a repository (`stats_api.rs`).
        .route("/stats", get(stats_api::get_stats))
        // `stats-dashboard` REQ-SDB-007: the children of a node side by side, a leader per metric (`stats_api.rs`).
        .route("/stats/compare", get(stats_api::compare_children))
        // `stats-dashboard` REQ-SDB-008: the entities one number of `/stats` is made of (`stats_api.rs`).
        .route("/stats/entities", get(stats_api::get_entities))
}
