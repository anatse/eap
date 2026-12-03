//! Cluster membership (P3-4, `ARCHITECTURE.md` §4.3's "no sticky routing"
//! deployment shape) — each `server` process self-registers into
//! `cluster_node` at startup and periodically renews `last_heartbeat_at`.
//! Same "process-lifetime background task" shape `outbox::spawn_relay`/
//! `gc::spawn_scheduler` already established (`tokio::spawn` + a sleep
//! loop over a handful of owned/cloned values, not `AppState` itself).
//!
//! **What "membership" means here.** There is no separate join/leave RPC
//! and no graceful-shutdown row deletion: a node is *live* while its
//! `last_heartbeat_at` is within [`STALE_AFTER`] of now, and *gone*
//! (crashed or cleanly stopped — indistinguishable, and deliberately so)
//! once it isn't. This matches the actual chaos scenario this task's own
//! DoD names ("kill a node under load") — a killed process never runs a
//! shutdown hook, so a design that only detects absence via staleness is
//! the one design that's actually exercised by that test, not a
//! simplification that dodges it.
//!
//! **The "defined latency" the DoD asks for**: a node that stops
//! heartbeating is reflected as gone within [`STALE_AFTER`] of its last
//! real heartbeat (three missed intervals at [`HEARTBEAT_INTERVAL`]'s
//! cadence — one miss could be a slow tick under load, three in a row is
//! real absence).
//!
//! **No routing/proxy here.** This module answers "which nodes are alive
//! right now," not "which node should serve this request" — this
//! codebase has no reverse proxy/gateway component of its own (a real
//! deployment fronts the cluster with one, same as `ARCHITECTURE.md`
//! §4.3 already assumes for its "no sticky routing" claim: any live node
//! can serve any stateless request). The failover story this task's
//! chaos test actually proves is downstream of membership, not a new
//! routing layer: once a dead node's heartbeat *and* whatever
//! [`crate::lease`] row it was holding both go stale, a different live
//! node can serve the next request/take over the lease with zero manual
//! intervention — `lease::try_acquire`'s own expired-lease takeover
//! (already proven by `lease::tests::an_expired_lease_can_be_taken_over`)
//! is the actual failover mechanism; this module is what lets a caller
//! *observe* that the failure happened at all.

use crate::authn;
use crate::state::AppState;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use sqlx::PgPool;
use std::time::Duration;

/// How often a live node renews its own heartbeat row.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// How long since a node's last heartbeat before it's no longer
/// considered live — three missed intervals, so one slow/delayed tick
/// under load never flaps a live node in and out of membership.
pub const STALE_AFTER: Duration = Duration::from_secs(15);

/// A row from `cluster_node`, as read by [`list_live_nodes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterNode {
    pub node_id: String,
    pub joined_at: chrono::DateTime<chrono::Utc>,
    pub last_heartbeat_at: chrono::DateTime<chrono::Utc>,
}

/// Self-registers (or, on a restart with a reused id, re-registers) this
/// node and starts its heartbeat loop. Runs for the process's whole
/// lifetime, same as `outbox::spawn_relay`.
pub fn spawn_heartbeat(pool: PgPool, node_id: String, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) = heartbeat_once(&pool, &node_id).await {
            tracing::error!(error = %e, node_id = %node_id, "cluster membership: initial self-registration failed");
        }
        loop {
            tokio::time::sleep(interval).await;
            if let Err(e) = heartbeat_once(&pool, &node_id).await {
                tracing::error!(error = %e, node_id = %node_id, "cluster membership: heartbeat renewal failed");
            }
        }
    })
}

/// One self-registration/renewal: insert the node's row if it's new,
/// otherwise bump `last_heartbeat_at`. A single upsert, same shape as
/// [`crate::lease::try_acquire`]'s own `INSERT ... ON CONFLICT`.
pub async fn heartbeat_once(pool: &PgPool, node_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO cluster_node (node_id, joined_at, last_heartbeat_at) VALUES ($1, now(), now()) \
         ON CONFLICT (node_id) DO UPDATE SET last_heartbeat_at = now()",
    )
    .bind(node_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Every node whose heartbeat is still within [`STALE_AFTER`] of now —
/// the cluster's current, real membership view.
pub async fn list_live_nodes(pool: &PgPool) -> sqlx::Result<Vec<ClusterNode>> {
    let stale_after_secs = STALE_AFTER.as_secs() as i64;
    let rows: Vec<(String, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT node_id, joined_at, last_heartbeat_at FROM cluster_node \
         WHERE last_heartbeat_at > now() - make_interval(secs => $1) \
         ORDER BY node_id",
    )
    .bind(stale_after_secs as f64)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(node_id, joined_at, last_heartbeat_at)| ClusterNode { node_id, joined_at, last_heartbeat_at })
        .collect())
}

/// `GET /cluster/nodes` — real membership, on demand. Any authenticated
/// caller may read it (same "not resource/org-scoped, just needs a real
/// identity" gate `audit.rs::list_audit_events` already uses): this is
/// operational visibility, not a resource with its own owner. Also this
/// module's real usage path — see the module's own doc for why a
/// membership view needs *some* caller, not just the heartbeat writer.
pub async fn list_nodes(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match list_live_nodes(&state.db_pool).await {
        Ok(nodes) => Json(nodes).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "failed to list cluster nodes");
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "failed to list cluster nodes").into_response()
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_node_that_heartbeats_is_listed_live() {
        let pool = test_support::ephemeral_db_pool().await;
        let node_id = format!("node-{}", uuid::Uuid::new_v4());

        heartbeat_once(&pool, &node_id).await.unwrap();

        let live = list_live_nodes(&pool).await.unwrap();
        assert!(live.iter().any(|n| n.node_id == node_id), "a node that just heartbeated must be live");
    }

    #[tokio::test]
    async fn a_node_whose_heartbeat_is_stale_is_not_listed() {
        let pool = test_support::ephemeral_db_pool().await;
        let node_id = format!("node-{}", uuid::Uuid::new_v4());

        // Simulate a node that heartbeated once, then died: its row is
        // older than STALE_AFTER.
        sqlx::query(
            "INSERT INTO cluster_node (node_id, joined_at, last_heartbeat_at) \
             VALUES ($1, now() - interval '1 hour', now() - interval '1 hour')",
        )
        .bind(&node_id)
        .execute(&pool)
        .await
        .unwrap();

        let live = list_live_nodes(&pool).await.unwrap();
        assert!(!live.iter().any(|n| n.node_id == node_id), "a stale node must not be reported as live");
    }

    #[tokio::test]
    async fn repeated_heartbeats_renew_the_same_row_rather_than_duplicating_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let node_id = format!("node-{}", uuid::Uuid::new_v4());

        heartbeat_once(&pool, &node_id).await.unwrap();
        let first: (chrono::DateTime<chrono::Utc>,) =
            sqlx::query_as("SELECT last_heartbeat_at FROM cluster_node WHERE node_id = $1")
                .bind(&node_id)
                .fetch_one(&pool)
                .await
                .unwrap();

        tokio::time::sleep(Duration::from_millis(20)).await;
        heartbeat_once(&pool, &node_id).await.unwrap();

        let count: (i64,) = sqlx::query_as("SELECT count(*) FROM cluster_node WHERE node_id = $1")
            .bind(&node_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count.0, 1, "a second heartbeat from the same node must renew its row, not add a second one");

        let second: (chrono::DateTime<chrono::Utc>,) =
            sqlx::query_as("SELECT last_heartbeat_at FROM cluster_node WHERE node_id = $1")
                .bind(&node_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(second.0 > first.0, "the renewed heartbeat must actually move last_heartbeat_at forward");
    }
}
