//! Inbound endpoint a repo's `post-receive` hook calls back into
//! (`ARCHITECTURE.md` §3.3, "Hook Dispatcher: pre-receive/post-receive ->
//! domain events"). The hook itself (installed per-repo by `repos.rs`) is
//! a thin forwarder.
//!
//! **PFIX-2:** the hook reports `X-Repo-Id` (was `X-Repo-Slug`) — since
//! the bare-repo dir's basename is now the repo's stable `RepoId` (a UUID,
//! PFIX-1/PFIX-2), not a human slug, the header name now says what it
//! actually carries.
//!
//! **PFIX-4 (Finding 3):** this used to publish straight to Kafka from
//! inside the callback — a dual write with no outbox, so a Redpanda
//! hiccup or a multi-ref push failing partway through meant some ref
//! updates never produced an event, silently. Now this handler only
//! writes `outbox` rows, all of one push's updates in a single Postgres
//! transaction (`outbox::record_push`) — either every ref update from
//! this push is durably recorded, or none is. A separate relay
//! (`outbox::spawn_relay`) delivers to Kafka on its own schedule.

use crate::outbox;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use uuid::Uuid;

/// Body is git's raw `post-receive` stdin format: one `<old> <new> <ref>`
/// line per updated ref. Records one outbox row per line, all in a single
/// transaction.
pub async fn post_receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let Some(repo_id_str) = headers
        .get("x-repo-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return (StatusCode::BAD_REQUEST, "missing X-Repo-Id header").into_response();
    };
    let Ok(repo_id) = Uuid::parse_str(&repo_id_str) else {
        return (StatusCode::BAD_REQUEST, "X-Repo-Id is not a valid UUID").into_response();
    };

    let text = String::from_utf8_lossy(&body);
    let updates: Vec<(String, String, String)> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next()) else {
                return None;
            };
            Some((old.to_string(), new.to_string(), refname.to_string()))
        })
        .collect();

    if updates.is_empty() {
        return (StatusCode::OK, "recorded 0 update(s)").into_response();
    }

    if let Err(e) = outbox::record_push(&state.db_pool, repo_id, &updates).await {
        tracing::error!(error = %e, repo_id = %repo_id, "failed to record outbox rows");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to record ref updates").into_response();
    }

    tracing::info!(repo_id = %repo_id, count = updates.len(), "outbox rows recorded");
    (StatusCode::OK, format!("recorded {} update(s)", updates.len())).into_response()
}
