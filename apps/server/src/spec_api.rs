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
//!
//! # `POST /systems/{id}/spec/requirement-ids` (task 9a-6)
//!
//! [`allocate_requirement_ids`] is the one *write* route in this module —
//! everything else above is read-only. It hands out `count` (default 1,
//! max [`MAX_ALLOCATION_COUNT`]) consecutive `REQ-<prefix>-NNN` ids for
//! `{id}`'s System, via [`spec::SpecStore::allocate_requirement_ids`] —
//! see that method's own doc for why a dedicated counter table, not
//! `MAX(...)` over the projection, is the only sound design (**D5**).
//!
//! **Authorization is deliberately not `read`/`admin` on the System, the
//! shape every other route in this module or `system_repositories.rs`
//! uses** — an id allocated here is destined to land in one specific
//! repository (the System's `role = 'SPEC'` member, task 9a-1), so the
//! real permission question is "can this caller write to *that*
//! repository," exactly the same reasoning `system_repositories.rs`'s
//! own module doc gives for why `POST .../system-repositories` checks
//! the repository, not only the System. A System with no bound `SPEC`
//! repository yet has nowhere for an allocated id to ever land, so that
//! case is a `409`, not a `404` (the System itself is real) or a silent
//! allocation into nothing.
//!
//! `prefix` is untrusted query input (**not** validated by the database
//! — `spec_requirement_id_allocation.prefix` is a bare `TEXT` column) and
//! is checked against a `^[A-Z][A-Z0-9]*$` pattern before it ever reaches
//! SQL, both because a malformed prefix can never produce an id
//! `crates/spec`'s own parser would accept, and because it is
//! concatenated (as a bind parameter, never via `format!`) into a
//! `regexp_match` pattern in `SpecStore::allocate_requirement_ids`'s own
//! seed query — restricting it to `[A-Z][A-Z0-9]*` rules out every regex
//! metacharacter before that ever happens.

use crate::authn;
use crate::role_bindings::error_response;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{OrgId, RepoId};
use metadata::SystemRepositoryRole;
use regex::Regex;
use serde::{Deserialize, Serialize};
use spec::{FindingKind, SpecScope, StoredSpecs};
use std::sync::LazyLock;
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

// -----------------------------------------------------------------------
// `POST /systems/{id}/spec/requirement-ids` (task 9a-6) — see this
// module's own doc for the authorization posture.
// -----------------------------------------------------------------------

/// `^[A-Z][A-Z0-9]*$` — matches `crates/spec::parser`'s own `STABLE_ID`
/// segment shape. No hyphens: an allocation is always for one flat
/// prefix segment (`REL`), never a pre-composed multi-segment id.
static PREFIX_PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9]*$").expect("static regex"));

/// A sane tripwire, not a real ceiling any legitimate capability area
/// name would approach.
const MAX_PREFIX_LEN: usize = 32;

const DEFAULT_ALLOCATION_COUNT: i64 = 1;
/// An agent authoring a change usually needs several ids at once, but a
/// single request handing out an unbounded batch is a real abuse/misuse
/// vector against `spec_requirement_id_allocation.next_number` for no
/// legitimate benefit — one atomic call already beats N round-trips.
const MAX_ALLOCATION_COUNT: i64 = 50;

#[derive(Debug, Deserialize)]
pub struct AllocateRequirementIdsQuery {
    /// `#[serde(default)]`, not required: a required field would fail
    /// axum's own `Query` extraction on a request with no query string at
    /// all, short-circuiting *before* this handler's own auth check ever
    /// runs — `search_api::SearchCommitsQuery`'s own doc has the fuller
    /// version of this reasoning. The empty-string case is rejected below,
    /// after authentication, by the same `PREFIX_PATTERN` check a
    /// nonsense prefix would hit anyway.
    #[serde(default)]
    pub prefix: String,
    pub count: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AllocateRequirementIdsResponse {
    pub ids: Vec<String>,
}

/// `POST /systems/{id}/spec/requirement-ids?prefix=REL&count=3` — see
/// this module's own "`POST .../requirement-ids`" doc section for the
/// full authorization/validation rationale.
pub async fn allocate_requirement_ids(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<AllocateRequirementIdsQuery>,
) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    // D1: `{id}` must really be a `kind = 'SYSTEM'` org node, the same
    // gate `system_repositories::authorize_system` uses.
    let org = match state.organizations.get_organization(system_id).await {
        Ok(org) => org,
        Err(e) => return error_response(e),
    };
    if org.kind != metadata::OrgKind::System {
        return (
            StatusCode::BAD_REQUEST,
            format!("org {system_id} is not a System (kind = {:?}) -- requirement ids only allocate for a SYSTEM node", org.kind.as_str()),
        )
            .into_response();
    }

    if query.prefix.is_empty() || query.prefix.len() > MAX_PREFIX_LEN || !PREFIX_PATTERN.is_match(&query.prefix) {
        return (StatusCode::BAD_REQUEST, format!("prefix must match ^[A-Z][A-Z0-9]*$ and be at most {MAX_PREFIX_LEN} characters, got {:?}", query.prefix))
            .into_response();
    }

    let count = query.count.unwrap_or(DEFAULT_ALLOCATION_COUNT);
    if !(1..=MAX_ALLOCATION_COUNT).contains(&count) {
        return (StatusCode::BAD_REQUEST, format!("count must be between 1 and {MAX_ALLOCATION_COUNT}, got {count}")).into_response();
    }

    // The id lands in the System's role=SPEC repository (task 9a-1), so
    // that repository -- not the System itself -- is the real authority
    // boundary (this module's own doc). No SPEC repository bound yet
    // means there is nowhere for the id to ever land.
    let members = match state.system_repositories.list_for_system(system_id).await {
        Ok(members) => members,
        Err(e) => return error_response(e),
    };
    let Some(spec_repo) = members.iter().find(|m| m.role == SystemRepositoryRole::Spec) else {
        return (StatusCode::CONFLICT, "this System has no spec repository (system_repository role=SPEC) to allocate requirement ids into").into_response();
    };

    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(spec_repo.repo_id), Action::Write).await {
        return authn::forbidden(e);
    }

    match state.spec.allocate_requirement_ids(system_id.as_uuid(), &query.prefix, count).await {
        Ok(ids) => Json(AllocateRequirementIdsResponse { ids }).into_response(),
        Err(e) => error_response(e),
    }
}
