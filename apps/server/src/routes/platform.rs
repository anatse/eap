//! Health, metrics, build info and cluster status.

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
}
