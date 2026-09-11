//! `agent_run_path_policy` admin API (`repo-scoped-agent-path-policy` task
//! 1.3, REQ-AEP-002 — `crates/metadata/src/agent_run_path_policy.rs`'s own
//! module doc has the full resolution-order rationale).
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/agent-run-path-policy` | `read` on the repo |
//! | `PUT /repos/{id}/agent-run-path-policy` | `admin` on the repo |
//! | `DELETE /repos/{id}/agent-run-path-policy` | `admin` on the repo |
//!
//! `admin` for the two writes, mirroring `branch_protection.rs`'s own
//! reasoning verbatim: widening (or narrowing) the sandbox an Agent Run's
//! writes are confined to is the same class of structural, repo-wide policy
//! change branch protection already gates behind `admin`, not `write`.
//! `read` (not `admin`) for the GET, since seeing the *effective* policy —
//! including whether it's this repo's own override or just the deployment
//! default — is useful to anyone who can see the repo at all, the same bar
//! `GET /repos/{id}/branch-protection` itself uses.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, RepoId};
use metadata::PathPolicySource;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct SetAgentRunPathPolicyRequest {
    pub allowed_path_globs: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct EffectiveAgentRunPathPolicyResponse {
    pub repo_id: uuid::Uuid,
    pub allowed_path_globs: Vec<String>,
    /// `"repository"` | `"organization"` | `"deployment"` | `"default"` —
    /// see [`PathPolicySource`]'s own doc for what each means.
    pub source: String,
    /// Only set when `source == "organization"`: the `ltree` path of the
    /// organization ancestor the effective policy came from.
    pub source_org_path: Option<String>,
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "agent-run-path-policy API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Authenticates, then requires `action` on repo `id` -- mirrors
/// `branch_protection::authorize`, parameterized since this module's GET
/// needs only `Read` while its two writes need `Admin`.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn get_effective_policy(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let default = &state.agent_run_path_policy_config.allowed_path_globs;
    match state.agent_run_path_policy.resolve_for(repo_id, default).await {
        Ok(resolved) => {
            let source = resolved.source.as_str().to_string();
            let source_org_path = match resolved.source {
                PathPolicySource::Organization(path) => Some(path),
                _ => None,
            };
            Json(EffectiveAgentRunPathPolicyResponse {
                repo_id: id,
                allowed_path_globs: resolved.allowed_path_globs,
                source,
                source_org_path,
            })
            .into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn set_repo_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(req): Json<SetAgentRunPathPolicyRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.allowed_path_globs.is_empty() || req.allowed_path_globs.iter().any(|g| g.trim().is_empty()) {
        return error_response(Error::InvalidInput("allowed_path_globs must be non-empty and contain no blank entries".to_string()));
    }

    match state.agent_run_path_policy.set_repo(repo_id, &req.allowed_path_globs, Some(claims.subject.as_str())).await {
        Ok(()) => {
            tracing::info!(
                actor = %claims.subject, repo_id = %repo_id, allowed_path_globs = ?req.allowed_path_globs,
                "repository-level agent-run path policy set"
            );
            let default = &state.agent_run_path_policy_config.allowed_path_globs;
            match state.agent_run_path_policy.resolve_for(repo_id, default).await {
                Ok(resolved) => Json(EffectiveAgentRunPathPolicyResponse {
                    repo_id: id,
                    allowed_path_globs: resolved.allowed_path_globs,
                    source: resolved.source.as_str().to_string(),
                    source_org_path: None,
                })
                .into_response(),
                Err(e) => error_response(e),
            }
        }
        Err(e) => error_response(e),
    }
}

pub async fn clear_repo_policy(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    match state.agent_run_path_policy.clear_repo(repo_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, "repository-level agent-run path policy cleared");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}
