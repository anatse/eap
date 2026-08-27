//! `GET /repos/{id}/spec`, `GET /repos/{id}/spec/capabilities/{key}`,
//! `GET /repos/{id}/spec/requirements/{requirement_key}` (task 9a-5,
//! `ARCHITECTURE.md` §4.15). Reads the stored projection
//! (`spec::SpecStore::get_specs`, not a fresh git parse — the whole
//! point of `spec_import`'s own projection is that a read never touches
//! git), mirroring `architecture_api::get_architecture`'s own
//! authorization shape as instructed rather than inventing a new one.
//!
//! **Authorization is single-tier here, unlike `architecture_api`'s
//! two-tier binding visibility** — a spec projection has no equivalent
//! of `Binding.repo` (a fact that names a *second*, possibly-invisible
//! repository); everything it carries belongs to the one repository the
//! caller already asked about. The one real fork is *which* resource
//! `read` is checked against: [`spec::SpecScope::System`] checks the
//! System's own org node (so anyone with `read` on the System — not
//! necessarily on the underlying spec repository, which may live in an
//! unrelated org subtree per 9a-1's own D12) can see it; anything else
//! (`SpecScope::Repository`, or a `System` scope whose `system_id`
//! somehow came back `None`, which the store's own schema treats as an
//! inconsistent state, never a value this route should trust blindly)
//! falls back to `read` on the source repository itself — the same
//! "org-less falls back to the repo" posture `architecture_api::
//! authorize_shape` already uses for an org-less architecture model.
//!
//! **`parse_error` is on every one of these responses' own health
//! fields** (`SpecResponse::parse_error`) — "degrade but stay visible"
//! (9a-3's own module doc) is only real if a broken spec is diagnosable
//! over HTTP without shell access; hiding it behind a 200-with-no-error-
//! field would defeat the entire design.

use crate::authn;
use crate::role_bindings::error_response;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{OrgId, RepoId};
use serde::Serialize;
use spec::{FindingKind, SpecScope, StoredSpecs};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct SpecFindingResponse {
    pub kind: FindingKind,
    pub requirement: Option<String>,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct SpecCapabilitySummaryResponse {
    pub key: String,
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub requirement_count: usize,
}

#[derive(Debug, Serialize)]
pub struct SpecResponse {
    pub source_sha: String,
    /// The most recent sha that parsed cleanly — `None` if this repo has
    /// never had a successful import. `capabilities`/`findings` below
    /// always reflect *this* sha's own content, never `source_sha`'s,
    /// when the two differ (`parse_error` is then `Some`).
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
    pub scope: &'static str,
    pub system_id: Option<Uuid>,
    pub capabilities: Vec<SpecCapabilitySummaryResponse>,
    pub findings: Vec<SpecFindingResponse>,
}

#[derive(Debug, Serialize)]
pub struct SpecScenarioResponse {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct SpecRequirementResponse {
    pub id: String,
    pub is_stable: bool,
    pub name: String,
    pub text: String,
    pub scenarios: Vec<SpecScenarioResponse>,
}

#[derive(Debug, Serialize)]
pub struct SpecCapabilityResponse {
    pub key: String,
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub requirements: Vec<SpecRequirementResponse>,
}

#[derive(Debug, Serialize)]
pub struct SpecRequirementWithCapabilityResponse {
    pub id: String,
    pub is_stable: bool,
    pub name: String,
    pub text: String,
    pub scenarios: Vec<SpecScenarioResponse>,
    pub capability_key: String,
}

fn scope_str(scope: SpecScope) -> &'static str {
    match scope {
        SpecScope::System => "SYSTEM",
        SpecScope::Repository => "REPOSITORY",
    }
}

/// The one resource `read` is checked against — see this module's own
/// doc for why it's this, not `architecture_api`'s two-tier shape.
///
/// `Result<(), Response>`'s `Err` is the same `axum::response::Response`
/// every other `authorize`-shaped helper in `apps/server` already returns
/// (`architecture_api::authorize_shape`, `repo_role_bindings::authorize`,
/// `branch_protection::authorize`, ...).
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, claims: &Claims, repo_id: RepoId, stored: &StoredSpecs) -> Result<(), Response> {
    let resource = match (stored.scope, stored.system_id) {
        (SpecScope::System, Some(system_id)) => Resource::Organization(OrgId::new(system_id)),
        _ => Resource::Repository(repo_id),
    };
    state.authorizer.enforce(claims, resource, Action::Read).await.map(|_| ()).map_err(authn::forbidden)
}

fn finding_response(f: &spec::Finding) -> SpecFindingResponse {
    SpecFindingResponse { kind: f.kind, requirement: f.requirement.clone(), detail: f.detail.clone() }
}

fn scenario_response(s: &spec::Scenario) -> SpecScenarioResponse {
    SpecScenarioResponse { name: s.name.clone(), text: s.text.clone() }
}

fn requirement_response(r: &spec::Requirement) -> SpecRequirementResponse {
    SpecRequirementResponse {
        id: r.id.as_str().to_string(),
        is_stable: r.id.is_stable(),
        name: r.name.clone(),
        text: r.text.clone(),
        scenarios: r.scenarios.iter().map(scenario_response).collect(),
    }
}

pub async fn get_spec(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let stored = match state.spec.get_specs(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return (StatusCode::NOT_FOUND, "this repository has never declared an openspec/specs/ tree").into_response(),
        Err(e) => return error_response(e),
    };

    if let Err(response) = authorize(&state, &claims, repo_id, &stored).await {
        return response;
    }

    let capabilities = stored
        .capabilities
        .iter()
        .map(|c| SpecCapabilitySummaryResponse { key: c.id.clone(), title: c.title.clone(), purpose: c.purpose.clone(), requirement_count: c.requirements.len() })
        .collect();
    let findings = stored.findings.iter().map(finding_response).collect();

    Json(SpecResponse {
        source_sha: stored.source_sha,
        last_good_sha: stored.last_good_sha,
        parse_error: stored.parse_error,
        scope: scope_str(stored.scope),
        system_id: stored.system_id,
        capabilities,
        findings,
    })
    .into_response()
}

pub async fn get_spec_capability(State(state): State<AppState>, headers: HeaderMap, Path((id, key)): Path<(Uuid, String)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let stored = match state.spec.get_specs(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return (StatusCode::NOT_FOUND, "this repository has never declared an openspec/specs/ tree").into_response(),
        Err(e) => return error_response(e),
    };

    if let Err(response) = authorize(&state, &claims, repo_id, &stored).await {
        return response;
    }

    let Some(capability) = stored.capabilities.iter().find(|c| c.id == key) else {
        return (StatusCode::NOT_FOUND, "no such capability").into_response();
    };

    Json(SpecCapabilityResponse {
        key: capability.id.clone(),
        title: capability.title.clone(),
        purpose: capability.purpose.clone(),
        requirements: capability.requirements.iter().map(requirement_response).collect(),
    })
    .into_response()
}

pub async fn get_spec_requirement(State(state): State<AppState>, headers: HeaderMap, Path((id, requirement_key)): Path<(Uuid, String)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let stored = match state.spec.get_specs(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return (StatusCode::NOT_FOUND, "this repository has never declared an openspec/specs/ tree").into_response(),
        Err(e) => return error_response(e),
    };

    if let Err(response) = authorize(&state, &claims, repo_id, &stored).await {
        return response;
    }

    let found = stored.capabilities.iter().find_map(|c| c.requirements.iter().find(|r| r.id.as_str() == requirement_key).map(|r| (c, r)));
    let Some((capability, requirement)) = found else {
        return (StatusCode::NOT_FOUND, "no such requirement").into_response();
    };

    Json(SpecRequirementWithCapabilityResponse {
        id: requirement.id.as_str().to_string(),
        is_stable: requirement.id.is_stable(),
        name: requirement.name.clone(),
        text: requirement.text.clone(),
        scenarios: requirement.scenarios.iter().map(scenario_response).collect(),
        capability_key: capability.id.clone(),
    })
    .into_response()
}
