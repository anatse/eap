//! REST surface for the shared Phase 9g impact-analysis service.
//!
//! The actual repository resolution, architecture join and per-repository ACL
//! filtering live in `agentgw::ImpactAnalysis`. Keeping this module thin makes
//! the human REST endpoint and the agent MCP tool return the same facts.

use crate::{authn, role_bindings::error_response, state::AppState};
use agentgw::ImpactAnalysis;
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    Json,
};
use common::RepoId;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, Deserialize, Default)]
pub struct ImpactQuery {
    /// Optional changed paths. Repeated `path` query parameters are accepted.
    #[serde(default)]
    pub path: Vec<String>,
}

/// `GET /repos/{id}/impact` — human/API counterpart of MCP `get_impact`.
/// Both surfaces call the same shared service and therefore apply the same
/// exact URL resolution and independent source-repository ACL filtering.
pub async fn get_impact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_id): Path<Uuid>,
    Query(query): Query<ImpactQuery>,
) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let analyzer = ImpactAnalysis::new(
        state.authorizer.clone(),
        state.metadata.clone(),
        state.architecture.clone(),
        state.git_backend.clone(),
    );
    match analyzer.analyze(&claims, RepoId::new(repo_id), &query.path).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => error_response(error),
    }
}
