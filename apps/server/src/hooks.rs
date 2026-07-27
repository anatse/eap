//! Inbound endpoint a repo's `post-receive` hook calls back into
//! (`ARCHITECTURE.md` §3.3, "Hook Dispatcher: pre-receive/post-receive ->
//! domain events"). The hook itself (installed per-repo by `repos.rs`) is
//! a thin forwarder — this is where the actual event-bus publish happens,
//! keeping all Kafka-protocol logic centralized in Rust rather than
//! duplicated into shell.

use crate::events::RepositoryUpdated;
use crate::state::AppState;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};

/// Body is git's raw `post-receive` stdin format: one `<old> <new> <ref>`
/// line per updated ref. Publishes one `RepositoryUpdated` per line.
pub async fn post_receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let Some(repo_slug) = headers
        .get("x-repo-slug")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return (StatusCode::BAD_REQUEST, "missing X-Repo-Slug header").into_response();
    };

    let text = String::from_utf8_lossy(&body);
    let mut published = 0usize;

    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };

        let event = RepositoryUpdated {
            repo: repo_slug.clone(),
            r#ref: refname.to_string(),
            old: old.to_string(),
            new: new.to_string(),
        };

        if let Err(e) = state.event_producer.publish_repository_updated(&event).await {
            tracing::error!(error = %e, repo = %repo_slug, "failed to publish RepositoryUpdated");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to publish event").into_response();
        }
        published += 1;
        tracing::info!(repo = %repo_slug, r#ref = %refname, old, new, "RepositoryUpdated published");
    }

    (StatusCode::OK, format!("published {published} event(s)")).into_response()
}
