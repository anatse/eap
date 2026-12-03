//! `GET /repos/{id}/agent-activity` (Phase 7, 7E; found live, 2026-08-16 —
//! `agent_provenance` had a real MCP reader, `list_agent_activity`, but
//! no REST surface at all, so the whole Agent Gateway had nowhere to be
//! *seen* from the web UI, only driven). Reads the exact same table the
//! MCP tool does, with the exact same query shape — this route
//! deliberately doesn't call into `crates/agentgw` at all (that crate is
//! mounted as a `tower::Service` behind its own MCP-shaped auth, not a
//! library of REST handler helpers), it just re-issues the same simple
//! `SELECT` directly, matching this codebase's own low-abstraction
//! convention for a query this small (one table, one predicate, one
//! order-by) rather than inventing a shared-crate indirection for it.
//!
//! **`Action::Read`-gated, same as `history.rs`/`browse.rs`** — this is a
//! record of what already happened against a repository a caller can
//! already see, not a new privilege boundary.

use crate::authn;
use crate::state::AppState;
use agentgw::AgentActivityEntry;
use auth::authz::{Action, Resource};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use common::RepoId;
use serde::Deserialize;
use uuid::Uuid;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

#[derive(Debug, Deserialize)]
pub struct AgentActivityQuery {
    pub limit: Option<i64>,
}

pub async fn list_agent_activity(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<AgentActivityQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), Action::Read)
        .await
    {
        return authn::forbidden(e);
    }

    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let entries: Result<Vec<AgentActivityEntry>, sqlx::Error> = sqlx::query_as(
        "SELECT p.subject, p.token_kind, p.action, p.resource_ref, p.created_at, p.outcome, \
                d.title AS decision_title, d.body AS decision_body, \
                d.commit_sha AS decision_commit_sha, d.mr_id AS decision_mr_id, \
                p.model_id, p.session_id, p.agent_run_id, p.repository_change_id, p.agent_task_id, p.commit_sha, p.merge_request_id \
         FROM agent_provenance p \
         LEFT JOIN decision_record d \
           ON p.action = 'record_decision' AND d.id::text = p.resource_ref \
         WHERE p.repo_id = $1 ORDER BY p.created_at DESC LIMIT $2",
    )
    .bind(repo_id.as_uuid())
    .bind(limit)
    .fetch_all(&state.db_pool)
    .await;

    match entries {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "failed to list agent activity");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to list agent activity",
            )
                .into_response()
        }
    }
}
