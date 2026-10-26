//! Evidence API (evidence-graph REQ-EVG-004). Storage and the rule for what a statement proves are `crates/metadata::evidence`; this
//! module owns authorization and the REST surface, the split `check_runs.rs` uses.
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/evidence?sha=&repository_change_id=&predicate_type=&limit=` | `read` on the repo |
//!
//! Newest first. `sha` finds the statements whose subject is that commit, whether or not a change is linked; a statement whose subject is
//! a run (`agent.reported`) is found by `repository_change_id`. Every item carries `satisfies`, the questions it closes, so a caller reads
//! the difference between proof and a message from data and not from a name.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, RepoId};
use metadata::evidence::{self, Evidence, EvidenceFilter, Satisfied};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

#[derive(Debug, Deserialize)]
pub struct ListEvidenceQuery {
    pub sha: Option<String>,
    pub repository_change_id: Option<Uuid>,
    pub predicate_type: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct EvidenceResponse {
    pub id: Uuid,
    pub digest: String,
    pub subject_kind: String,
    pub subject_ref: String,
    pub predicate_type: String,
    pub predicate: serde_json::Value,
    pub produced_by_kind: String,
    pub produced_by_id: String,
    pub repository_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub produced_at: DateTime<Utc>,
    pub satisfies: Vec<Satisfied>,
}

impl From<Evidence> for EvidenceResponse {
    fn from(evidence: Evidence) -> Self {
        let satisfies = evidence::satisfies(&evidence);
        Self {
            id: evidence.id,
            digest: evidence.digest,
            subject_kind: evidence.subject_kind,
            subject_ref: evidence.subject_ref,
            predicate_type: evidence.predicate_type,
            predicate: evidence.predicate,
            produced_by_kind: evidence.produced_by_kind,
            produced_by_id: evidence.produced_by_id,
            repository_change_id: evidence.repository_change_id,
            agent_task_id: evidence.agent_task_id,
            produced_at: evidence.produced_at,
            satisfies,
        }
    }
}

fn error_response(error: Error) -> axum::response::Response {
    match error {
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Forbidden(_) => authn::forbidden(error),
        other => {
            tracing::error!(error = %other, "evidence API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn list_evidence(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<ListEvidenceQuery>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if query.sha.as_deref().is_some_and(|sha| sha.is_empty() || sha.len() > 255) {
        return error_response(Error::InvalidInput("sha must contain 1 to 255 characters".to_string()));
    }
    let filter = EvidenceFilter {
        sha: query.sha,
        repository_change_id: query.repository_change_id,
        predicate_type: query.predicate_type,
        limit: query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
    };
    match evidence::list(&state.db_pool, repo_id, &filter).await {
        Ok(rows) => Json(serde_json::json!({ "evidence": rows.into_iter().map(EvidenceResponse::from).collect::<Vec<_>>() })).into_response(),
        Err(error) => error_response(error),
    }
}
