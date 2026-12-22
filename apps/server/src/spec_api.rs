//! `GET /repos/{id}/spec`, `GET /repos/{id}/spec/status`,
//! `GET /repos/{id}/spec/capabilities/{key}`,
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
//! # `GET /systems/{id}/spec/changes` and `.../changes/{slug}` (tasks 9b-1b/9b-4)
//!
//! These routes read the System-level change projection created by
//! [`spec_import`](crate::spec_import) from `openspec/changes/`. A change is
//! deliberately addressed by its slug, not by an archive directory basename:
//! the date prefix is archival metadata and must not change the identity of a
//! change. Both routes require `read` on the System, which is the scope that
//! owns the change rather than the implementation repositories it may later
//! declare (D6/D8/D14). The single-change response also includes the
//! declared scope, mutable per-repository lifecycle rows and immutable
//! baseline snapshots; these remain separate from the Git-authored change
//! projection (D15/D16/D19).
//!
//! # `POST /systems/{id}/spec/changes/{slug}/snapshot` (task 9b-5)
//!
//! [`create_spec_change_snapshot`] captures the current default-branch tip
//! of the SPEC repository and every repository declared by `scope.yaml`.
//! The operation is authorized by `write` on the SPEC repository (the same
//! authority boundary used by requirement-id allocation), then delegates
//! immutability and exact target-set validation to
//! [`spec::SpecStore::create_change_snapshot`]. This is the operational
//! bridge between a declared multi-repository change and a reproducible
//! baseline; it deliberately resolves real Git heads rather than accepting
//! caller-supplied SHAs.
//!
//! # `POST /systems/{id}/spec/requirement-ids` (task 9a-6)
//!
//! [`allocate_requirement_ids`] is the one *write* route in this module —
//! everything else above is read-only. It hands out `count` (default
//! [`spec::DEFAULT_ALLOCATION_COUNT`], max [`spec::MAX_ALLOCATION_COUNT`])
//! consecutive `REQ-<prefix>-NNN` ids for `{id}`'s System, via
//! [`spec::SpecStore::allocate_requirement_ids`] — the same validation
//! (`spec::validate_allocation_prefix`/`validate_allocation_count`) also
//! backs `crates/agentgw`'s `allocate_requirement_ids` MCP tool, so a
//! caller gets the identical rules through either surface —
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
use common::{Error, OrgId, RepoId, RepoPath};
use metadata::SystemRepositoryRole;
use serde::{Deserialize, Serialize};
use spec::{validate_allocation_count, validate_allocation_prefix, FindingKind, ProductProcessDiscoveryOutcome, ProductProcessDiscoverySource, SpecScope, StoredProductProcessExecution, StoredSpecs};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ConsolidationCapabilityResponse {
    pub key: String,
    pub title: Option<String>,
    pub requirement_count: usize,
}

#[derive(Debug, Serialize)]
pub struct ConsolidationRequirementResponse {
    pub capability_key: String,
    pub requirement_key: String,
    pub name: String,
    pub stable: bool,
    pub id_issued: bool,
}

#[derive(Debug, Serialize)]
pub struct ConsolidationCollisionResponse {
    pub capability_key: String,
    pub requirement_key: Option<String>,
    pub kind: &'static str,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct ConsolidationPreviewResponse {
    pub system_id: Uuid,
    pub spec_repo_id: Option<Uuid>,
    pub local_source_sha: String,
    pub system_source_sha: Option<String>,
    pub line_ref: Option<String>,
    pub local_source_ref: Option<String>,
    pub system_source_ref: Option<String>,
    pub new_capabilities: Vec<ConsolidationCapabilityResponse>,
    pub new_requirements: Vec<ConsolidationRequirementResponse>,
    pub identical_requirements: usize,
    pub collisions: Vec<ConsolidationCollisionResponse>,
}

impl From<spec::ConsolidationPreview> for ConsolidationPreviewResponse {
    fn from(preview: spec::ConsolidationPreview) -> Self {
        Self {
            system_id: preview.system_id,
            spec_repo_id: preview.spec_repo_id.map(|id| id.as_uuid()),
            local_source_sha: preview.local_source_sha,
            system_source_sha: preview.system_source_sha,
            line_ref: None,
            local_source_ref: None,
            system_source_ref: None,
            new_capabilities: preview
                .new_capabilities
                .into_iter()
                .map(|capability| ConsolidationCapabilityResponse { key: capability.key, title: capability.title, requirement_count: capability.requirement_count })
                .collect(),
            new_requirements: preview
                .new_requirements
                .into_iter()
                .map(|requirement| ConsolidationRequirementResponse {
                    capability_key: requirement.capability_key,
                    requirement_key: requirement.requirement_key,
                    name: requirement.name,
                    stable: requirement.stable,
                    id_issued: requirement.id_issued,
                })
                .collect(),
            identical_requirements: preview.identical_requirements,
            collisions: preview
                .collisions
                .into_iter()
                .map(|collision| ConsolidationCollisionResponse {
                    capability_key: collision.capability_key,
                    requirement_key: collision.requirement_key,
                    kind: match collision.kind {
                        spec::ConsolidationCollisionKind::CapabilityMetadataDiffers => "capability_metadata_differs",
                        spec::ConsolidationCollisionKind::RequirementTextDiffers => "requirement_text_differs",
                    },
                    detail: collision.detail,
                })
                .collect(),
        }
    }
}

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
    /// The most recent sha that parsed cleanly — `None` if this repo has
    /// never had a successful import. `capabilities`/`findings` below
    /// always reflect *this* sha's own content, never `source_sha`'s,
    /// when the two differ (`parse_error` is then `Some`).
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
    pub scope: &'static str,
    pub system_id: Option<Uuid>,
    /// The repository whose `openspec/specs/` this projection was read from.
    /// For an implementation repository inside a System this is the System's
    /// `SPEC` repository, not the requested one (REQ-AGENT-SDD-021); the UI
    /// must name it rather than imply the local tree is on screen.
    pub source_repo_id: Uuid,
    /// `"own"`, `"system"`, or `"own_system_has_no_spec"` -- see
    /// `spec::SpecResolution`.
    pub resolution: &'static str,
    /// The System whose projection was requested or whose specification is
    /// still missing. `None` when `resolution` is `"own"`.
    pub resolution_system_id: Option<Uuid>,
    /// The requested repository still has its own `openspec/specs/`
    /// projection, but the answer came from its System's SPEC repository.
    /// The page may only say "the local tree is not used" when this is true.
    pub requested_repo_has_own_projection: bool,
    /// User-reported (2026-09-10): `system_id`/`scope` are a snapshot from
    /// the last successful push, not a live join -- see
    /// `spec::StoredSpecs::system_registration_out_of_date`'s own doc for
    /// why. `true` means this repository's `system_repository` `SPEC`
    /// registration has since changed and a fresh push would report a
    /// different `system_id`/change history than what is shown here.
    pub system_registration_out_of_date: bool,
    pub capabilities: Vec<SpecCapabilitySummaryResponse>,
    pub findings: Vec<SpecFindingResponse>,
}

#[derive(Debug, Deserialize, Default)]
pub struct BrowsingLineQuery {
    #[serde(rename = "ref", default)]
    pub rref: Option<String>,
    #[serde(default)]
    pub source_sha: Option<String>,
    #[serde(default)]
    pub line_key: Option<String>,
}

fn check_line_version(sha: &common::Oid, expected: Option<&str>) -> Result<(), Box<Response>> {
    if expected.is_some_and(|expected| expected != sha.to_string()) {
        return Err(Box::new((StatusCode::CONFLICT, "selected branch moved since this view was loaded; refresh the line view").into_response()));
    }
    Ok(())
}

/// Explicit browsing refs must identify a branch, never a tag, SHA or default fallback.
pub(crate) async fn resolve_line_ref(
    state: &AppState,
    repo_id: RepoId,
    rref: &str,
) -> Result<common::Oid, Box<Response>> {
    if !rref.starts_with("refs/heads/") || rref.len() == "refs/heads/".len() {
        return Err(Box::new((
            StatusCode::BAD_REQUEST,
            "line ref must be a full refs/heads/... name",
        )
            .into_response()));
    }
    let refs = state
        .git_backend
        .list_refs(repo_id)
        .await
        .map_err(|error| Box::new({
            tracing::error!(%error, %repo_id, "failed to list refs for line-aware OpenSpec read");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to resolve selected branch",
            )
                .into_response()
        }))?;
    refs.into_iter()
        .find(|candidate| candidate.name == rref)
        .map(|candidate| candidate.target)
        .ok_or_else(|| Box::new((StatusCode::NOT_FOUND, "selected branch does not exist").into_response()))
}

async fn selected_spec_source(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
) -> Result<(RepoId, Option<Uuid>), Box<Response>> {
    let memberships = state
        .system_repositories
        .list_for_repo(repo_id)
        .await
        .map_err(error_response)?;
    let mut systems = memberships
        .iter()
        .map(|m| m.system_id.as_uuid())
        .collect::<Vec<_>>();
    systems.sort_unstable();
    systems.dedup();
    match systems.as_slice() {
        [] => {
            let claims = authn::authenticate(state, headers).await?;
            state
                .authorizer
                .enforce(&claims, Resource::Repository(repo_id), Action::Read)
                .await
                .map_err(authn::forbidden)?;
            Ok((repo_id, None))
        }
        [system_id] => {
            let system_id = OrgId::new(*system_id);
            authorize_system_read(state, headers, system_id).await?;
            let members = state
                .system_repositories
                .list_for_system(system_id)
                .await
                .map_err(error_response)?;
            let spec_repo = members
                .iter()
                .find(|m| m.role == SystemRepositoryRole::Spec)
                .map(|m| m.repo_id)
                .ok_or_else(|| Box::new({
                    (StatusCode::NOT_FOUND, "System has no SPEC repository").into_response()
                }))?;
            Ok((spec_repo, Some(system_id.as_uuid())))
        }
        _ => Err(Box::new((
            StatusCode::CONFLICT,
            "repository belongs to multiple Systems; selected spec source is ambiguous",
        )
            .into_response())),
    }
}

async fn parse_specs_at(
    state: &AppState,
    repo_id: RepoId,
    sha: &common::Oid,
) -> Result<Vec<spec::Capability>, Box<Response>> {
    let entries = state
        .git_backend
        .list_tree(repo_id, sha.clone(), "openspec/specs")
        .await
        .map_err(|error| {
            tracing::error!(%error, %repo_id, %sha, "failed to list selected OpenSpec tree");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to read selected OpenSpec tree",
            )
                .into_response()
        })?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "selected branch has no openspec/specs directory",
            )
                .into_response()
        })?;
    let mut capabilities = Vec::new();
    for entry in entries.into_iter().filter(|entry| entry.is_dir) {
        let path = format!("openspec/specs/{}/spec.md", entry.name);
        let Some(bytes) = state.git_backend.read_blob_at_path(repo_id, sha.clone(), &path).await
            .map_err(|error| { tracing::error!(%error, %repo_id, %sha, %path, "failed to read selected OpenSpec file"); (StatusCode::INTERNAL_SERVER_ERROR, "failed to read selected OpenSpec file").into_response() })? else { continue };
        let content = String::from_utf8(bytes).map_err(|_| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("{path} is not valid UTF-8"),
            )
                .into_response()
        })?;
        capabilities.push(spec::parse(&entry.name, &content).map_err(|error| {
            (StatusCode::UNPROCESSABLE_ENTITY, format!("{path}: {error}")).into_response()
        })?);
    }
    spec::check_unique_ids(&capabilities).map_err(|error| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("duplicate requirement ids: {error:?}"),
        )
            .into_response()
    })?;
    Ok(capabilities)
}


/// The lightweight state probe used by the repository UI after a push.
#[derive(Debug, Serialize)]
pub struct SpecStatusResponse {
    pub status: &'static str,
    pub current_sha: Option<String>,
    pub source_sha: Option<String>,
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WorkingAgreementQuery {
    /// `#[serde(default)]` for the same reason `AllocateRequirementIdsQuery`
    /// documents: a required field fails axum's `Query` extraction before
    /// this handler's auth check runs.
    #[serde(default)]
    pub artifact_type: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WorkingAgreementProvenanceResponse {
    /// `"repository"`, `"organization"`, or `"deployment"`.
    pub level: &'static str,
    /// `"file"` (`openspec/config.yaml`) or `"platform"`.
    pub channel: &'static str,
    /// The declaring organization's `ltree` path -- present only when
    /// `level` is `"organization"`.
    pub org_path: Option<String>,
}

impl From<spec::AgreementProvenance> for WorkingAgreementProvenanceResponse {
    fn from(p: spec::AgreementProvenance) -> Self {
        Self { level: p.level.as_str(), channel: p.channel.as_str(), org_path: p.org_path }
    }
}

#[derive(Debug, Serialize)]
pub struct WorkingAgreementRuleResponse {
    pub artifact_type: String,
    pub text: String,
    pub source: WorkingAgreementProvenanceResponse,
}

#[derive(Debug, Serialize)]
pub struct WorkingAgreementArtifactTypeResponse {
    pub artifact_type: String,
    pub source: WorkingAgreementProvenanceResponse,
}

/// `GET /repos/{id}/working-agreement` -- the human-facing half of
/// `get_working_agreement` (REQ-AGENT-SDD-032). Same source (this
/// repository's `openspec/config.yaml` plus the platform-side declarations)
/// and the same assembly (`agentgw::working_agreement_layers` +
/// `spec::resolve_agreement_layered`), so the MCP setup page and an agent
/// read the same words.
#[derive(Debug, Serialize)]
pub struct WorkingAgreementResponse {
    pub context: Option<String>,
    pub context_source: Option<WorkingAgreementProvenanceResponse>,
    pub rule: Option<WorkingAgreementRuleResponse>,
    pub available_artifact_types: Vec<WorkingAgreementArtifactTypeResponse>,
    pub has_agreement: bool,
    pub incomplete_reason: Option<String>,
}

pub async fn get_working_agreement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<WorkingAgreementQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // A repository's own agreement is a question about that repository, not
    // its System's spec projection -- `read` on the repository itself, the
    // same posture `get_spec_status`'s no-projection branch uses.
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }

    // The file channel: openspec/config.yaml at the default branch tip.
    // An unborn HEAD or a missing file both mean "no file channel", not an
    // error -- the platform channel below may still have content.
    let file_config = match state.git_backend.resolve_head(repo_id).await {
        Ok(Some(branch)) => {
            let tip = match crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, &branch).await {
                Ok(sha) => sha,
                Err(e) => return error_response(e),
            };
            match state.git_backend.read_blob_at_path(repo_id, tip, "openspec/config.yaml").await {
                Ok(Some(bytes)) => match String::from_utf8(bytes) {
                    Ok(text) => match spec::parse_config(&text) {
                        Ok(config) => config,
                        Err(e) => return (StatusCode::UNPROCESSABLE_ENTITY, format!("openspec/config.yaml is malformed: {e}")).into_response(),
                    },
                    Err(_) => return (StatusCode::UNPROCESSABLE_ENTITY, "openspec/config.yaml is not valid UTF-8").into_response(),
                },
                Ok(None) => spec::WorkingAgreementConfig::default(),
                Err(e) => return error_response(e),
            }
        }
        Ok(None) => spec::WorkingAgreementConfig::default(),
        Err(e) => return error_response(e),
    };

    let layers = match agentgw::working_agreement_layers(file_config, state.working_agreement.as_ref(), repo_id).await {
        Ok(layers) => layers,
        Err(e) => return error_response(e),
    };
    let resolved = spec::resolve_agreement_layered(&layers, query.artifact_type.as_deref());
    Json(WorkingAgreementResponse {
        context_source: resolved.context_provenance.map(WorkingAgreementProvenanceResponse::from),
        context: resolved.context,
        rule: resolved.rule.map(|rule| WorkingAgreementRuleResponse { artifact_type: rule.artifact_type, text: rule.text, source: rule.provenance.into() }),
        available_artifact_types: resolved
            .available_artifact_types
            .into_iter()
            .map(|t| WorkingAgreementArtifactTypeResponse { artifact_type: t.artifact_type, source: t.provenance.into() })
            .collect(),
        has_agreement: resolved.has_agreement,
        incomplete_reason: resolved.incomplete_reason,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct PutWorkingAgreementDeclarationRequest {
    /// The general project context. `None` (absent or explicit `null`)
    /// removes it; a string sets it.
    #[serde(default)]
    pub context: Option<String>,
    /// One entry per artifact type. This map is the complete desired set:
    /// a type not listed is removed.
    #[serde(default)]
    pub rules: std::collections::BTreeMap<String, String>,
}

/// `PUT /repos/{id}/working-agreement/declaration` -- replace this
/// repository's own *platform-side* working-agreement declaration
/// (REQ-AGENT-SDD-034's second channel, for a repository that has not
/// adopted `openspec/config.yaml`). `admin` on the repository, the same bar
/// `branch_protection`'s own repo rules use. The file channel, when
/// present, still wins over anything set here.
pub async fn put_repo_working_agreement_declaration(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<PutWorkingAgreementDeclarationRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await {
        return authn::forbidden(error);
    }
    let context = req.context.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let rules: std::collections::BTreeMap<String, String> = req.rules.into_iter().filter(|(_, v)| !v.trim().is_empty()).collect();
    match state.working_agreement.replace_repo_declaration(repo_id, context, &rules).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, "repository working-agreement declaration replaced");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `PUT /orgs/{id}/working-agreement/declaration` -- the organization-level
/// default every repository under this org node inherits unless a more
/// specific level declares the same slot. `admin` on the organization.
pub async fn put_org_working_agreement_declaration(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<PutWorkingAgreementDeclarationRequest>,
) -> Response {
    let org_id = OrgId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Organization(org_id), Action::Admin).await {
        return authn::forbidden(error);
    }
    let context = req.context.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let rules: std::collections::BTreeMap<String, String> = req.rules.into_iter().filter(|(_, v)| !v.trim().is_empty()).collect();
    match state.working_agreement.replace_org_declaration(org_id, context, &rules).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, org_id = %org_id, "organization working-agreement declaration replaced");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

fn projection_status(
    has_spec_tree: bool,
    current_sha: Option<&str>,
    source_sha: Option<&str>,
    parse_error: Option<&str>,
) -> &'static str {
    if let Some(error) = parse_error
        && !error.is_empty()
    {
        return "error";
    }
    match (current_sha, source_sha) {
        (Some(current), Some(source)) if current == source => "ready",
        (Some(_), Some(_)) => "pending",
        (Some(_), None) if has_spec_tree => "pending",
        _ => "empty",
    }
}

#[derive(Debug, Serialize)]
pub struct SpecScenarioResponse {
    pub name: String,
    pub text: String,
    pub verifications: Vec<spec::ScenarioVerification>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SpecRequirementWithCapabilityResponse {
    pub id: String,
    pub is_stable: bool,
    pub name: String,
    pub text: String,
    pub scenarios: Vec<SpecScenarioResponse>,
    pub capability_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeSummaryResponse {
    pub source_repo_id: Uuid,
    pub slug: String,
    pub title: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<chrono::DateTime<chrono::Utc>>,
    pub delta_count: usize,
    pub task_count: usize,
    pub completed_task_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_origin: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeResponse {
    pub source_repo_id: Uuid,
    pub slug: String,
    pub title: Option<String>,
    pub proposal: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<chrono::DateTime<chrono::Utc>>,
    pub deltas: Vec<spec::ChangeDelta>,
    pub tasks: Vec<spec::ChangeTask>,
    pub scope: Vec<Uuid>,
    pub repository_changes: Vec<SpecRepositoryChangeResponse>,
    pub snapshots: Vec<SpecChangeSnapshotResponse>,
    /// Task 1.5 of `openspec/changes/cross-repo-change-set`: every
    /// coordinated agent workspace opened against this change (there may
    /// be several — a retry, a different agent, reopened work), each with
    /// its own per-repository branch and merge-request state. Deliberately
    /// carries no aggregate "ready" field: computing that live from real
    /// merge-request/check state, rather than storing or approximating it
    /// here, is task 1.3's own scope (design.md decision Р4) — this route
    /// exposes the facts a reader needs to judge readiness themselves
    /// until that computation exists.
    pub workspaces: Vec<SpecChangeWorkspaceResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeWorkspaceResponse {
    pub id: Uuid,
    pub workspace_key: String,
    pub branch_prefix: String,
    /// Branch-creation status only (`CREATING`/`READY`/`PARTIAL`/`FAILED`)
    /// — the same status `agentgw::get_workspace` reports, unrelated to
    /// merge-request/stack readiness.
    pub status: String,
    /// Task 1.3 (**REQ-AGENT-SDD-019**): whether this set can be merged,
    /// computed on every read from the merge requests themselves and the
    /// real Merge Gate — never stored, never derived from
    /// `repository_change.status`, which is a *declared* planning intent
    /// and may legitimately disagree with what actually happened.
    ///
    /// `MERGED` (every repository merged), `PARTIALLY_MERGED` (some did,
    /// some did not — the set must be resumed, never reported complete),
    /// `BLOCKED` (at least one repository has no merge request, or one the
    /// Merge Gate refuses), or `READY` (every repository has an open merge
    /// request its own gate allows).
    pub readiness: String,
    /// Every repository that has **not merged yet**, named rather than
    /// merely counted — an unready set must say *which* repository is
    /// outstanding, or the reader cannot act on it. A repository whose
    /// merge request is open and passes its gate is listed too, as `OPEN`:
    /// "ready to merge" is not "merged".
    pub outstanding: Vec<SpecChangeOutstandingRepositoryResponse>,
    pub repositories: Vec<SpecChangeWorkspaceRepositoryResponse>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeOutstandingRepositoryResponse {
    pub repo_id: Uuid,
    /// `OPEN` (mergeable, not yet merged), `BLOCKED`, `CLOSED`, or
    /// `NO_MERGE_REQUEST`.
    pub state: String,
    /// The Merge Gate's own reasons, verbatim — including the failing
    /// check's context — so a blocked repository explains itself instead
    /// of merely reporting that it is blocked.
    pub reasons: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeWorkspaceRepositoryResponse {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub branch_name: String,
    pub branch_status: String,
    pub branch_error: Option<String>,
    pub merge_request_id: Option<Uuid>,
    pub mr_status: Option<String>,
    pub mr_error: Option<String>,
    /// Present only once a merge request has actually been opened
    /// (`merge_request_id.is_some()`) — the same target/status/stack
    /// fields `MergeRequestResponse` itself carries, read fresh from
    /// `merge_request` rather than cached, matching design.md Р4's "the
    /// merge requests are the source of truth" rule.
    pub merge_request_target_repo_id: Option<Uuid>,
    pub merge_request_target_branch: Option<String>,
    pub merge_request_status: Option<String>,
    pub stacked_on_mr_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct SpecRepositoryChangeResponse {
    pub id: Uuid,
    pub spec_change_id: Uuid,
    pub repo_id: Uuid,
    pub status: spec::RepositoryChangeStatus,
    pub task_count: usize,
    pub completed_task_count: usize,
    pub artifact_count: usize,
    pub verified_artifact_count: usize,
    pub merge_request_count: usize,
    pub merged_merge_request_count: usize,
    /// Human-actionable reasons why the lifecycle cannot advance further.
    /// These are derived from the same durable counts as `status`.
    pub blockers: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeSnapshotResponse {
    pub spec_change_id: Uuid,
    pub repo_id: Uuid,
    pub base_sha: String,
    pub target_ref: Option<String>,
    pub binding_generation_id: Option<Uuid>,
    pub taken_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct ConfirmSpecChangeTargetRequest {
    pub line_key: String,
    pub reason: String,
    #[serde(default)]
    pub decision: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeAdoptionResponse {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub repository_change_status: spec::RepositoryChangeStatus,
    pub tasks: Vec<crate::agent_tasks::AgentTaskResponse>,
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
    SpecScenarioResponse { name: s.name.clone(), text: s.text.clone(), verifications: spec::scenario_verifications(&s.text) }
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

fn change_summary_response(c: spec::StoredChangeSummary) -> SpecChangeSummaryResponse {
    SpecChangeSummaryResponse {
        source_repo_id: c.source_repo_id.as_uuid(),
        slug: c.slug,
        title: c.title,
        created_from_sha: c.created_from_sha,
        archived_at: c.archived_at,
        delta_count: c.delta_count,
        task_count: c.task_count,
        completed_task_count: c.completed_task_count,
        catalog_origin: None,
    }
}

fn lifecycle_blockers(progress: &spec::RepositoryChangeProgress) -> Vec<String> {
    let mut blockers = Vec::new();
    if progress.task_count == 0 {
        blockers.push("no adopted agent tasks".to_string());
    } else if progress.completed_task_count < progress.task_count {
        blockers.push(format!("{} of {} adopted tasks are not done", progress.task_count - progress.completed_task_count, progress.task_count));
    }
    if progress.artifact_count == 0 {
        blockers.push("no implementation commit is linked to this change".to_string());
    }
    if progress.verified_artifact_count < progress.artifact_count {
        blockers.push(format!("{} of {} implementation commits lack a successful check", progress.artifact_count - progress.verified_artifact_count, progress.artifact_count));
    }
    if progress.merge_request_count == 0 {
        blockers.push("no Merge Request is linked to this change".to_string());
    } else if progress.merged_merge_request_count < progress.merge_request_count {
        blockers.push(format!("{} of {} linked Merge Requests are not merged", progress.merge_request_count - progress.merged_merge_request_count, progress.merge_request_count));
    }
    blockers
}

fn repository_change_response(progress: spec::RepositoryChangeProgress) -> SpecRepositoryChangeResponse {
    let blockers = lifecycle_blockers(&progress);
    let c = progress.repository_change;
    SpecRepositoryChangeResponse {
        id: c.id,
        spec_change_id: c.spec_change_id,
        repo_id: c.repo_id.as_uuid(),
        status: c.status,
        task_count: progress.task_count,
        completed_task_count: progress.completed_task_count,
        artifact_count: progress.artifact_count,
        verified_artifact_count: progress.verified_artifact_count,
        merge_request_count: progress.merge_request_count,
        merged_merge_request_count: progress.merged_merge_request_count,
        blockers,
    }
}

fn snapshot_response(s: spec::StoredChangeSnapshot) -> SpecChangeSnapshotResponse {
    SpecChangeSnapshotResponse { spec_change_id: s.spec_change_id, repo_id: s.repo_id.as_uuid(), base_sha: s.base_sha, target_ref: s.target_ref, binding_generation_id: s.binding_generation_id, taken_at: s.taken_at }
}

fn change_response(
    c: spec::StoredChange,
    repository_changes: Vec<spec::RepositoryChangeProgress>,
    snapshots: Vec<spec::StoredChangeSnapshot>,
    workspaces: Vec<SpecChangeWorkspaceResponse>,
) -> SpecChangeResponse {
    let scope = repository_changes.iter().map(|change| change.repository_change.repo_id.as_uuid()).collect();
    SpecChangeResponse {
        source_repo_id: c.source_repo_id.as_uuid(),
        slug: c.slug,
        title: c.title,
        proposal: c.proposal,
        created_from_sha: c.created_from_sha,
        archived_at: c.archived_at,
        deltas: c.deltas,
        tasks: c.tasks,
        scope,
        repository_changes: repository_changes.into_iter().map(repository_change_response).collect(),
        snapshots: snapshots.into_iter().map(snapshot_response).collect(),
        workspaces,
        source_sha: None,
        line_ref: None,
    }
}

/// Authenticates and authorizes a System-scoped spec read. Unlike a
/// repository-scoped spec read, there is no source repository in the URL:
/// the System is the resource whose engineering model is being read.
///
/// **Falls back to `Read` on the System's own `SPEC` repository** when the
/// direct System-org check fails -- the MCP-side twin,
/// `crates/agentgw::AgentGateway::authorize_system_tool`, carries the full
/// reasoning (a real deployment hit "not authorized to read this System"
/// for a caller who could already `GET /repos/{spec_repo}/tree` the exact
/// same `openspec/changes/...` content the read exposes, just parsed;
/// System-org standing and SPEC-repository standing are independent grants
/// with nothing carrying one to the other). Read only -- `authorize_system_
/// write` below gets no such fallback.
// Deliberate: same response shape as the sibling authorization helpers.
#[allow(clippy::result_large_err)]
pub(crate) async fn authorize_system_read(state: &AppState, headers: &HeaderMap, system_id: OrgId) -> Result<Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    let org = state.organizations.get_organization(system_id).await.map_err(error_response)?;
    if org.kind != metadata::OrgKind::System {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("org {system_id} is not a System (kind = {:?}) -- system spec changes only apply to a SYSTEM node", org.kind.as_str()),
        )
            .into_response());
    }
    if state.authorizer.enforce(&claims, Resource::Organization(system_id), Action::Read).await.is_ok() {
        return Ok(claims);
    }
    if let Ok(members) = state.system_repositories.list_for_system(system_id).await {
        let spec_repo = members.iter().find(|m| m.role == SystemRepositoryRole::Spec);
        if let Some(spec_repo) = spec_repo
            && state.authorizer.enforce(&claims, Resource::Repository(spec_repo.repo_id), Action::Read).await.is_ok()
        {
            return Ok(claims);
        }
    }
    Err((
        StatusCode::FORBIDDEN,
        format!(
            "not authorized to read System {:?} ({system_id}) -- grant read on this org via a role binding, or on its SPEC repository; POST /orgs's own bootstrap grant covers only whoever created the System",
            org.slug.as_str()
        ),
    )
        .into_response())
}

// Adoption creates queue rows and advances execution state, so it needs the
// System's write authority. The implementation repository is checked
// separately by the action below because a System membership is not itself a
// repository ACL grant.
#[allow(clippy::result_large_err)]
async fn authorize_system_write(state: &AppState, headers: &HeaderMap, system_id: OrgId) -> Result<Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    let org = state.organizations.get_organization(system_id).await.map_err(error_response)?;
    if org.kind != metadata::OrgKind::System {
        return Err((StatusCode::BAD_REQUEST, format!("org {system_id} is not a System (kind = {:?})", org.kind.as_str())).into_response());
    }
    state.authorizer.enforce(&claims, Resource::Organization(system_id), Action::Write).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn get_spec(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<BrowsingLineQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if let Some(rref) = query.rref.as_deref() {
        let (source_repo_id, system_id) =
            match selected_spec_source(&state, &headers, repo_id).await {
                Ok(value) => value,
                Err(response) => return *response,
            };
        let sha = match resolve_line_ref(&state, source_repo_id, rref).await {
            Ok(sha) => sha,
            Err(response) => return *response,
        };
        if let Err(response) = check_line_version(&sha, query.source_sha.as_deref()) { return *response; }
        let parsed = match parse_specs_at(&state, source_repo_id, &sha).await {
            Ok(value) => value,
            Err(response) => return *response,
        };
        return Json(SpecResponse {
            source_sha: sha.to_string(),
            line_ref: Some(rref.to_owned()),
            last_good_sha: None,
            parse_error: None,
            scope: if system_id.is_some() {
                "SYSTEM"
            } else {
                "REPOSITORY"
            },
            system_id,
            source_repo_id: source_repo_id.as_uuid(),
            resolution: if system_id.is_some() { "system" } else { "own" },
            resolution_system_id: system_id,
            requested_repo_has_own_projection: source_repo_id != repo_id,
            system_registration_out_of_date: false,
            capabilities: parsed
                .iter()
                .map(|c| SpecCapabilitySummaryResponse {
                    key: c.id.clone(),
                    title: c.title.clone(),
                    purpose: c.purpose.clone(),
                    requirement_count: c.requirements.len(),
                })
                .collect(),
            findings: Vec::new(),
        })
        .into_response();
    }

    // Task 1.6: an implementation repository resolves to its System's own
    // specification, so an agent never has to know where the specs live.
    let stored = match state.spec.resolve_specs_for(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                "neither this repository nor its System has declared an openspec/specs/ tree",
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    };

    if let Err(response) = authorize(&state, &claims, repo_id, &stored).await {
        return response;
    }

    let capabilities = stored
        .capabilities
        .iter()
        .map(|c| SpecCapabilitySummaryResponse {
            key: c.id.clone(),
            title: c.title.clone(),
            purpose: c.purpose.clone(),
            requirement_count: c.requirements.len(),
        })
        .collect();
    let findings = stored.findings.iter().map(finding_response).collect();

    Json(SpecResponse {
        source_sha: stored.source_sha,
        line_ref: None,
        last_good_sha: stored.last_good_sha,
        parse_error: stored.parse_error,
        scope: scope_str(stored.scope),
        system_id: stored.system_id,
        source_repo_id: stored.source_repo_id.as_uuid(),
        resolution: stored.resolution.as_str(),
        resolution_system_id: stored.resolution.system_id(),
        requested_repo_has_own_projection: stored.requested_repo_has_own_projection,
        system_registration_out_of_date: stored.system_registration_out_of_date,
        capabilities,
        findings,
    })
    .into_response()
}

/// `GET /repos/{id}/spec/consolidation-preview` — read-only: what moving this
/// repository's own `openspec/specs/` into its System would involve. It never
/// writes and never allocates an id; the transfer itself is a change in the
/// SPEC repository with human approval.
pub async fn get_consolidation_preview(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<BrowsingLineQuery>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let memberships = match state.system_repositories.list_for_repo(repo_id).await {
        Ok(memberships) => memberships,
        Err(e) => return error_response(e),
    };
    if memberships.iter().any(|membership| membership.role == SystemRepositoryRole::Spec) {
        return (StatusCode::BAD_REQUEST, "this repository is a System's SPEC repository; its projection is already the System's specification").into_response();
    }
    let systems: Vec<Uuid> = memberships.iter().map(|membership| membership.system_id.as_uuid()).collect();
    let system_id = match systems.as_slice() {
        [] => return (StatusCode::NOT_FOUND, "this repository is not a participant of any System, so its own spec tree is already its specification").into_response(),
        [only] => *only,
        several => {
            return (
                StatusCode::CONFLICT,
                format!(
                    "repository {repo_id} participates in {} Systems ({}); name the System to migrate into instead of having one guessed",
                    several.len(),
                    several.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
                ),
            )
                .into_response()
        }
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(system_id)), Action::Read).await {
        return authn::forbidden(error);
    }
    if let Some(line_key) = query.rref.as_deref() {
        let memberships = match state.system_repositories.list_for_system(OrgId::new(system_id)).await {
            Ok(memberships) => memberships,
            Err(error) => return error_response(error),
        };
        let Some(spec_repo) = memberships.into_iter().find(|membership| membership.role == SystemRepositoryRole::Spec).map(|membership| membership.repo_id) else {
            return (StatusCode::NOT_FOUND, "System has no SPEC repository").into_response();
        };
        let local_binding = match state.spec.current_line_binding(system_id, line_key, repo_id).await {
            Ok(Some(binding)) => binding,
            Ok(None) => return (StatusCode::NOT_FOUND, "participant has no binding for selected line").into_response(),
            Err(error) => return error_response(error),
        };
        let system_binding = match state.spec.current_line_binding(system_id, line_key, spec_repo).await {
            Ok(Some(binding)) => binding,
            Ok(None) => return (StatusCode::NOT_FOUND, "SPEC repository has no binding for selected line").into_response(),
            Err(error) => return error_response(error),
        };
        for binding in [&local_binding, &system_binding] {
            if binding.continuity != "CONTINUOUS" {
                return (StatusCode::CONFLICT, format!("selected line binding is {}", binding.continuity)).into_response();
            }
        }
        let local_sha = match resolve_line_ref(&state, repo_id, &local_binding.ref_name).await { Ok(sha) => sha, Err(response) => return *response };
        if local_binding.observed_sha.as_deref() != Some(local_sha.as_str()) {
            return (StatusCode::CONFLICT, "participant binding is stale; refresh its observed target before consolidation").into_response();
        }
        let system_sha = match resolve_line_ref(&state, spec_repo, &system_binding.ref_name).await { Ok(sha) => sha, Err(response) => return *response };
        if system_binding.observed_sha.as_deref() != Some(system_sha.as_str()) {
            return (StatusCode::CONFLICT, "SPEC binding is stale; refresh its observed target before consolidation").into_response();
        }
        let local = match parse_specs_at(&state, repo_id, &local_sha).await { Ok(value) => value, Err(response) => return *response };
        let system = match parse_specs_at(&state, spec_repo, &system_sha).await { Ok(value) => value, Err(response) => return *response };
        return match state.spec.consolidation_preview_from_sources(system_id, Some(spec_repo), local_sha.to_string(), Some(system_sha.to_string()), &local, &system).await {
            Ok(preview) => {
                let mut response = ConsolidationPreviewResponse::from(preview);
                response.line_ref = Some(line_key.to_owned());
                response.local_source_ref = Some(local_binding.ref_name);
                response.system_source_ref = Some(system_binding.ref_name);
                Json(response).into_response()
            }
            Err(error) => error_response(error),
        };
    }
    match state.spec.consolidation_preview(repo_id, system_id).await {
        Ok(Some(preview)) => Json(ConsolidationPreviewResponse::from(preview)).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "this repository has no own openspec/specs/ project to transfer").into_response(),
        Err(e) => error_response(e),
    }
}

/// Returns the latest validated product-process definitions projected from Git.
/// The request reads the projection only; it never reparses the repository tree.
pub async fn get_product_processes(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }
    match state.spec.get_process_definitions(repo_id).await {
        Ok(definitions) => Json(definitions).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
pub struct StartProductProcessExecutionRequest {
    pub process_slug: String,
    pub idempotency_key: String,
    pub session_id: Option<Uuid>,
    pub source_conversation_session_id: Option<Uuid>,
    pub source_sha: Option<String>,
    pub instruction: Option<String>,
}

/// Starts one immutable, idempotent process execution for an existing repository change.
pub async fn start_product_process_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, change_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<StartProductProcessExecutionRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await {
        return authn::forbidden(error);
    }
    let started = match (request.session_id, request.source_conversation_session_id, request.source_sha.as_deref(), request.instruction.as_deref()) {
        (Some(session_id), None, Some(source_sha), Some(instruction)) => state.spec.start_git_discovery_execution(
            repo_id, change_id, &request.process_slug, &request.idempotency_key,
            Some(session_id), None, source_sha, instruction, &claims.subject,
        ).await,
        (None, source_session_id, Some(source_sha), Some(instruction)) => state.spec.start_git_discovery_execution(
            repo_id, change_id, &request.process_slug, &request.idempotency_key,
            None, source_session_id, source_sha, instruction, &claims.subject,
        ).await,
        (None, None, None, None) => state.spec.start_product_process_execution(
            repo_id, change_id, &request.process_slug, &request.idempotency_key, &claims.subject,
        ).await,
        _ => Err(common::Error::InvalidInput("Git Discovery Start needs one source context, source_sha and instruction together".into())),
    };
    match started {
        Ok((execution, created)) => {
            let status = if created { StatusCode::CREATED } else { StatusCode::OK };
            (status, Json(execution)).into_response()
        }
        Err(error) => error_response(error),
    }
}

/// Lists only executions owned by the requested repository change.
pub async fn list_product_process_executions(State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, change_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }
    match state.spec.list_product_process_executions(repo_id, change_id).await {
        Ok(executions) => Json::<Vec<StoredProductProcessExecution>>(executions).into_response(),
        Err(error) => error_response(error),
    }
}

/// `evidence-gated-transitions` 2.2 (REQ-EGT-003): why a transition of an execution is allowed or not, per requirement.
pub async fn explain_product_process_transition(
    State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, change_id, execution_id, transition_id)): Path<(Uuid, Uuid, Uuid, String)>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }
    match state.spec.explain_product_process_transition(repo_id, change_id, execution_id, &transition_id).await {
        Ok(explanation) => Json(explanation).into_response(),
        Err(error) => error_response(error),
    }
}

/// `?limit=` of the release answer (REQ-RWA-005): the last N merge requests and commits, 50 by default, 500 at most.
#[derive(Debug, Deserialize)]
pub struct ReleaseExplanationQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `release-why-allowed` (REQ-RWA-001, REQ-RWA-002, REQ-RWA-004): why a change is merged and allowed, in one answer.
pub async fn explain_change_release(
    State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, change_id)): Path<(Uuid, Uuid)>, Query(query): Query<ReleaseExplanationQuery>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }
    match state.spec.explain_change_release(repo_id, change_id, query.limit).await {
        Ok(explanation) => Json(explanation).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductProcessExecutionCommandRequest {
    pub action: String,
    pub idempotency_key: String,
    pub expected_revision: i64,
    pub reason: String,
}

pub async fn command_product_process_execution(
    State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, change_id, execution_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(request): Json<ProductProcessExecutionCommandRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await { Ok(claims) => claims, Err(response) => return response };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await { return authn::forbidden(error); }
    match state.spec.command_product_process_execution(repo_id, change_id, execution_id, &request.action, &request.idempotency_key, request.expected_revision, &request.reason, &claims.subject).await {
        Ok(execution) => {
            let status = if matches!(request.action.as_str(), "pause" | "cancel") { StatusCode::ACCEPTED } else { StatusCode::OK };
            (status, Json(execution)).into_response()
        }
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachTaskToProductProcessExecutionRequest { pub execution_id: Uuid }

pub async fn attach_task_to_product_process_execution(
    State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, task_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<AttachTaskToProductProcessExecutionRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await { Ok(claims) => claims, Err(response) => return response };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await { return authn::forbidden(error); }
    let result = async {
        let mut tx = state.db_pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let row: Option<(Option<Uuid>, Option<Uuid>, Uuid, String)> = sqlx::query_as(
            "SELECT t.repository_change_id, t.product_process_execution_id, e.repository_change_id, e.status
               FROM agent_task t JOIN product_process_execution e ON e.id = $2 AND e.repo_id = $3
              WHERE t.id = $1 AND t.repo_id = $3 FOR UPDATE OF t FOR SHARE OF e",
        ).bind(task_id).bind(request.execution_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some((task_change, existing_execution, execution_change, execution_status)) = row else { return Err(Error::NotFound("task or execution not found".into())); };
        if execution_status != "active" { return Err(Error::Conflict("tasks cannot be attached while the execution is pausing or paused".into())); }
        if task_change.is_none() || task_change != Some(execution_change) { return Err(Error::InvalidInput("task and product-process execution must belong to the same repository change".into())); }
        if existing_execution.is_some_and(|id| id != request.execution_id) { return Err(Error::Conflict("task is already associated with another product-process execution".into())); }
        let active_run: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_run WHERE agent_task_id = $1 AND status IN ('created','running'))").bind(task_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if active_run { return Err(Error::Conflict("task with an active Agent Run cannot be attached to a product-process execution".into())); }
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2, updated_at = now() WHERE id = $1").bind(task_id).bind(request.execution_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok::<_, Error>(())
    }.await;
    match result { Ok(()) => (StatusCode::OK, Json(serde_json::json!({"task_id":task_id,"execution_id":request.execution_id}))).into_response(), Err(error) => error_response(error) }
}

pub async fn list_pausing_product_process_executions(State(state): State<AppState>, headers: HeaderMap, Path(repo_uuid): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await { Ok(claims) => claims, Err(response) => return response };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await { return authn::forbidden(error); }
    match state.spec.list_pausing_product_process_executions(repo_id).await {
        Ok(executions) => Json(executions).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn confirm_product_process_pause(State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, execution_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await { Ok(claims) => claims, Err(response) => return response };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await { return authn::forbidden(error); }
    match state.spec.acknowledge_product_process_pause(repo_id, execution_id, &claims.subject).await {
        Ok(true) => (StatusCode::OK, Json(serde_json::json!({"confirmed": true}))).into_response(),
        Ok(false) => (StatusCode::ACCEPTED, Json(serde_json::json!({"confirmed": false}))).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn list_product_process_cancellation_work(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await { return response; }
    match state.spec.list_product_process_cancellation_work().await {
        Ok(work) => Json(work).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn confirm_product_process_cancellation(State(state): State<AppState>, headers: HeaderMap, Path((repo_uuid, execution_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await { Ok(claims) => claims, Err(response) => return response };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await { return authn::forbidden(error); }
    match state.spec.acknowledge_product_process_cancellation(repo_id, execution_id, &claims.subject).await {
        Ok(true) => (StatusCode::OK, Json(serde_json::json!({"confirmed": true}))).into_response(),
        Ok(false) => (StatusCode::ACCEPTED, Json(serde_json::json!({"confirmed": false}))).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordProductProcessDiscoveryResultRequest {
    pub stage_id: String,
    pub output: String,
    pub outcome: ProductProcessDiscoveryOutcome,
    pub summary: String,
    pub reason: Option<String>,
    pub intent_sha: String,
    pub spec_sha: String,
    pub sources: Vec<ProductProcessDiscoverySource>,
}

fn is_full_git_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Records a typed Discovery result against a pinned execution and verifies
/// every source reference resolves inside the owning repository.
pub async fn record_product_process_discovery_result(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, change_id, execution_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(request): Json<RecordProductProcessDiscoveryResultRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await {
        return authn::forbidden(error);
    }
    if !is_full_git_sha(&request.intent_sha) || !is_full_git_sha(&request.spec_sha) {
        return error_response(Error::InvalidInput("intent_sha and spec_sha must be full lowercase Git object IDs".into()));
    }
    let mut conversation_version_found = false;
    for source in &request.sources {
        match source {
            ProductProcessDiscoverySource::GitDocument { sha, path } => {
                if !is_full_git_sha(sha)
                    || path.is_empty()
                    || path.starts_with('/')
                    || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
                {
                    return error_response(Error::InvalidInput("Git document source must use a full commit SHA and a repository-relative file path".into()));
                }
                let oid = match common::Oid::new(sha.clone()) {
                    Ok(oid) => oid,
                    Err(error) => return error_response(error),
                };
                match state.git_backend.read_blob_at_path(repo_id, oid, path).await {
                    Ok(Some(_)) => {}
                    Ok(None) => return error_response(Error::InvalidInput("Git document source does not exist at the specified SHA".into())),
                    Err(error) => {
                        tracing::error!(error = %error, repo_id = %repo_id, sha, path, "failed to verify Discovery Git document source");
                        return error_response(Error::Other("failed to verify Git document source".into()));
                    }
                }
            }
            ProductProcessDiscoverySource::ConversationEvent { session_id, event_id } => {
                let version: Option<(Option<String>, Option<String>)> = match sqlx::query_as(
                    "SELECT cs.intent_sha, cs.spec_sha FROM conversation_session cs
                     JOIN conversation_event ce ON ce.session_id = cs.id
                     WHERE cs.id = $1 AND ce.id = $2 AND cs.repo_id = $3",
                )
                .bind(session_id)
                .bind(event_id)
                .bind(repo_id.as_uuid())
                .fetch_optional(&state.db_pool)
                .await
                {
                    Ok(row) => row,
                    Err(error) => {
                        tracing::error!(error = %error, "failed to verify Discovery conversation event");
                        return error_response(Error::Other("failed to verify conversation source".into()));
                    }
                };
                let Some((Some(intent_sha), Some(spec_sha))) = version else {
                    return error_response(Error::InvalidInput("conversation event must belong to this repository and have pinned intent/spec versions".into()));
                };
                if intent_sha != request.intent_sha || spec_sha != request.spec_sha {
                    return error_response(Error::InvalidInput("Discovery intent/spec versions must match the linked conversation".into()));
                }
                conversation_version_found = true;
            }
            ProductProcessDiscoverySource::DevVerification { session_id } => {
                let exists: Result<bool, sqlx::Error> = sqlx::query_scalar(
                    "SELECT EXISTS (
                       SELECT 1 FROM dev_verification_session d
                       JOIN spec_execution_plan p ON p.id = d.execution_plan_id
                       JOIN repository_change rc ON rc.spec_change_id = p.spec_change_id AND rc.repo_id = d.repo_id
                       WHERE d.id = $1 AND d.repo_id = $2 AND rc.id = $3
                     )",
                )
                .bind(session_id)
                .bind(repo_id.as_uuid())
                .bind(change_id)
                .fetch_one(&state.db_pool)
                .await;
                match exists {
                    Ok(true) => {}
                    Ok(false) => return error_response(Error::InvalidInput("Dev verification evidence does not belong to this repository".into())),
                    Err(error) => {
                        tracing::error!(error = %error, "failed to verify Discovery Dev evidence");
                        return error_response(Error::Other("failed to verify Dev evidence source".into()));
                    }
                }
            }
        }
    }
    if !conversation_version_found {
        return error_response(Error::InvalidInput("Discovery result must link a conversation event carrying its intent/spec versions".into()));
    }
    match state.spec.record_product_process_discovery_result(
        repo_id,
        change_id,
        execution_id,
        &request.stage_id,
        &request.output,
        request.outcome,
        &request.summary,
        request.reason.as_deref(),
        &request.intent_sha,
        &request.spec_sha,
        &request.sources,
        &claims.subject,
    ).await {
        Ok(result) => (StatusCode::CREATED, Json(result)).into_response(),
        Err(error) => error_response(error),
    }
}

/// `GET /repos/{id}/spec/status` — distinguishes an actually empty
/// repository from a commit whose OpenSpec projection is still being built.
/// This endpoint may inspect only the tiny `openspec/specs/` path while the
/// full projection remains owned by the asynchronous importer; normal
/// `GET /spec` therefore stays a pure stored-projection read.
pub async fn get_spec_status(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    // Deliberately *not* resolved to the System's specification repository
    // the way the read routes are (task 1.6): this route answers "did this
    // repository's own last push parse", which is a question about this
    // repository. Answering it from another repository's import health would
    // report a status this one does not have.
    let stored = match state.spec.get_specs(repo_id).await {
        Ok(stored) => stored,
        Err(e) => return error_response(e),
    };

    // A SYSTEM-scoped projection is visible through the System ACL, just as
    // the full projection is. With no projection yet there is no alternate
    // scope to authorize, so the repository itself is the only honest check.
    if let Some(stored) = stored.as_ref() {
        if let Err(response) = authorize(&state, &claims, repo_id, stored).await {
            return response;
        }
    } else if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }

    let current_sha = match state.git_backend.resolve_head(repo_id).await {
        Ok(Some(branch)) => match crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, &branch).await {
            Ok(sha) => Some(sha.to_string()),
            Err(e) => return error_response(e),
        },
        Ok(None) => None,
        Err(e) => return error_response(e),
    };

    // If there is no stored projection, look only for the expected directory
    // to avoid reporting "pending" forever for an ordinary repository.
    let has_spec_tree = if stored.is_none() {
        match current_sha.as_deref() {
            Some(sha) => {
                let commit = match common::Oid::new(sha.to_string()) {
                    Ok(commit) => commit,
                    Err(e) => return error_response(e),
                };
                let openspec = match state.git_backend.list_tree(repo_id, commit.clone(), "").await {
                    Ok(Some(entries)) => entries.into_iter().find(|entry| entry.name == "openspec" && entry.is_dir).map(|entry| entry.oid),
                    Ok(None) => None,
                    Err(e) => return error_response(e),
                };
                match openspec {
                    Some(_) => match state.git_backend.list_tree(repo_id, commit, "openspec").await {
                        Ok(Some(entries)) => entries.into_iter().any(|entry| entry.name == "specs" && entry.is_dir),
                        Ok(None) => false,
                        Err(e) => return error_response(e),
                    },
                    None => false,
                }
            }
            None => false,
        }
    } else {
        false
    };

    let status = projection_status(
        has_spec_tree,
        current_sha.as_deref(),
        stored.as_ref().map(|value| value.source_sha.as_str()),
        stored.as_ref().and_then(|value| value.parse_error.as_deref()),
    );
    Json(SpecStatusResponse {
        status,
        current_sha,
        source_sha: stored.as_ref().map(|value| value.source_sha.clone()),
        last_good_sha: stored.as_ref().and_then(|value| value.last_good_sha.clone()),
        parse_error: stored.and_then(|value| value.parse_error),
    })
    .into_response()
}

pub async fn get_spec_capability(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, key)): Path<(Uuid, String)>,
    Query(query): Query<BrowsingLineQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if let Some(rref) = query.rref.as_deref() {
        let (source_repo_id, _) = match selected_spec_source(&state, &headers, repo_id).await {
            Ok(value) => value,
            Err(response) => return *response,
        };
        let sha = match resolve_line_ref(&state, source_repo_id, rref).await {
            Ok(sha) => sha,
            Err(response) => return *response,
        };
        if let Err(response) = check_line_version(&sha, query.source_sha.as_deref()) { return *response; }
        let parsed = match parse_specs_at(&state, source_repo_id, &sha).await {
            Ok(value) => value,
            Err(response) => return *response,
        };
        let Some(capability) = parsed.iter().find(|capability| capability.id == key) else {
            return (
                StatusCode::NOT_FOUND,
                "no such capability on selected branch",
            )
                .into_response();
        };
        return Json(SpecCapabilityResponse {
            key: capability.id.clone(),
            title: capability.title.clone(),
            purpose: capability.purpose.clone(),
            requirements: capability
                .requirements
                .iter()
                .map(requirement_response)
                .collect(),
            source_sha: Some(sha.to_string()),
            line_ref: Some(rref.to_owned()),
        })
        .into_response();
    }

    // Task 1.6: an implementation repository resolves to its System's own
    // specification, so an agent never has to know where the specs live.
    let stored = match state.spec.resolve_specs_for(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                "neither this repository nor its System has declared an openspec/specs/ tree",
            )
                .into_response();
        }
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
        requirements: capability
            .requirements
            .iter()
            .map(requirement_response)
            .collect(),
        source_sha: None,
        line_ref: None,
    })
    .into_response()
}

pub async fn get_spec_requirement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, requirement_key)): Path<(Uuid, String)>,
    Query(query): Query<BrowsingLineQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if let Some(rref) = query.rref.as_deref() {
        let (source_repo_id, _) = match selected_spec_source(&state, &headers, repo_id).await {
            Ok(value) => value,
            Err(response) => return *response,
        };
        let sha = match resolve_line_ref(&state, source_repo_id, rref).await {
            Ok(sha) => sha,
            Err(response) => return *response,
        };
        if let Err(response) = check_line_version(&sha, query.source_sha.as_deref()) { return *response; }
        let parsed = match parse_specs_at(&state, source_repo_id, &sha).await {
            Ok(value) => value,
            Err(response) => return *response,
        };
        let found = parsed.iter().find_map(|c| {
            c.requirements
                .iter()
                .find(|r| r.id.as_str() == requirement_key)
                .map(|r| (c, r))
        });
        let Some((capability, requirement)) = found else {
            return (
                StatusCode::NOT_FOUND,
                "no such requirement on selected branch",
            )
                .into_response();
        };
        return Json(SpecRequirementWithCapabilityResponse {
            id: requirement.id.as_str().to_string(),
            is_stable: requirement.id.is_stable(),
            name: requirement.name.clone(),
            text: requirement.text.clone(),
            scenarios: requirement
                .scenarios
                .iter()
                .map(scenario_response)
                .collect(),
            capability_key: capability.id.clone(),
            source_sha: Some(sha.to_string()),
            line_ref: Some(rref.to_owned()),
        })
        .into_response();
    }

    // Task 1.6: an implementation repository resolves to its System's own
    // specification, so an agent never has to know where the specs live.
    let stored = match state.spec.resolve_specs_for(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                "neither this repository nor its System has declared an openspec/specs/ tree",
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    };

    if let Err(response) = authorize(&state, &claims, repo_id, &stored).await {
        return response;
    }

    let found = stored.capabilities.iter().find_map(|c| {
        c.requirements
            .iter()
            .find(|r| r.id.as_str() == requirement_key)
            .map(|r| (c, r))
    });
    let Some((capability, requirement)) = found else {
        return (StatusCode::NOT_FOUND, "no such requirement").into_response();
    };

    Json(SpecRequirementWithCapabilityResponse {
        id: requirement.id.as_str().to_string(),
        is_stable: requirement.id.is_stable(),
        name: requirement.name.clone(),
        text: requirement.text.clone(),
        scenarios: requirement
            .scenarios
            .iter()
            .map(scenario_response)
            .collect(),
        capability_key: capability.id.clone(),
        source_sha: None,
        line_ref: None,
    })
    .into_response()
}

/// `GET /systems/{id}/spec/changes` — the current System-level change
/// projection, ordered by slug for a stable agent-facing read.
pub async fn get_spec_changes(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<BrowsingLineQuery>) -> Response {
    let system_id = OrgId::new(id);
    if let Err(response) = authorize_system_read(&state, &headers, system_id).await {
        return response;
    }

    if let Some(line_ref) = query.rref.as_deref() {
        let members = match state.system_repositories.list_for_system(system_id).await { Ok(members) => members, Err(error) => return error_response(error) };
        let Some(spec_repo) = members.iter().find(|member| member.role == SystemRepositoryRole::Spec).map(|member| member.repo_id) else {
            return (StatusCode::NOT_FOUND, "System has no SPEC repository").into_response();
        };
        let line_sha = match resolve_line_ref(&state, spec_repo, line_ref).await { Ok(sha) => sha, Err(response) => return *response };
        if let Err(response) = check_line_version(&line_sha, query.source_sha.as_deref()) { return *response; }
        let line_changes = match parse_line_changes(&state, spec_repo, &line_sha).await { Ok(changes) => changes, Err(response) => return *response };
        let default_changes = match state.git_backend.resolve_head(spec_repo).await {
            Ok(Some(branch)) => match resolve_line_ref(&state, spec_repo, &format!("refs/heads/{}", branch.trim_start_matches("refs/heads/"))).await {
                Ok(sha) if sha != line_sha => match parse_line_changes(&state, spec_repo, &sha).await { Ok(changes) => changes, Err(response) => return *response },
                Ok(_) => line_changes.clone(),
                Err(response) => return *response,
            },
            Ok(None) => Vec::new(),
            Err(error) => return error_response(error),
        };
        let inherited = default_changes.into_iter().map(|change| (change.slug.clone(), change)).collect::<std::collections::HashMap<_, _>>();
        return Json(line_changes.into_iter().map(|change| SpecChangeSummaryResponse {
            source_repo_id: spec_repo.as_uuid(), slug: change.slug.clone(), title: change.title.clone(),
            created_from_sha: change.created_from_sha.clone(), archived_at: change.archived_at,
            delta_count: change.deltas.len(), task_count: change.tasks.len(),
            completed_task_count: change.tasks.iter().filter(|task| task.done).count(),
            catalog_origin: Some(if inherited.get(&change.slug).is_some_and(|entry| entry.same_catalog_entry(&change)) { "inherited" } else { "line" }),
        }).collect::<Vec<_>>()).into_response();
    }

    match state.spec.get_changes_for_line(system_id.as_uuid(), query.line_key.as_deref().unwrap_or("legacy")).await {
        Ok(changes) => Json(changes.into_iter().map(change_summary_response).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub(crate) async fn parse_line_changes(state: &AppState, repo_id: RepoId, sha: &common::Oid) -> Result<Vec<spec::ParsedChangeInput>, Box<Response>> {
    let entries = state.git_backend.list_tree(repo_id, sha.clone(), "openspec/changes").await
        .map_err(|error| { tracing::error!(%error, %repo_id, %sha, "failed to read selected OpenSpec changes"); (StatusCode::INTERNAL_SERVER_ERROR, "failed to read selected OpenSpec changes").into_response() })?
        .unwrap_or_default();
    let deps = crate::spec_import::SpecImportDeps { git_backend: state.git_backend.clone(), system_repositories: state.system_repositories.clone(), metadata: state.metadata.clone(), model_catalog: state.model_catalog.clone(), store: state.spec.as_ref().clone() };
    crate::spec_import::parse_changes_tree(&deps, repo_id, sha, entries, &sha.to_string()).await.map(|(changes, _corrections)| changes).map_err(|error| Box::new(match error {
        crate::spec_import::ChangesReadError::Retry(_) => (StatusCode::INTERNAL_SERVER_ERROR, "failed to read selected OpenSpec change files").into_response(),
        crate::spec_import::ChangesReadError::ParseFailed(detail) => (StatusCode::UNPROCESSABLE_ENTITY, detail).into_response(),
    }))
}

/// `GET /systems/{id}/spec/changes/{slug}` — one change by its stable slug,
/// including the raw proposal, deltas, checklist tasks, scope/lifecycle and
/// immutable baseline snapshots.
pub async fn get_spec_change(State(state): State<AppState>, headers: HeaderMap, Path((id, slug)): Path<(Uuid, String)>, Query(query): Query<BrowsingLineQuery>) -> Response {
    let system_id = OrgId::new(id);
    if let Err(response) = authorize_system_read(&state, &headers, system_id).await {
        return response;
    }

    if let Some(line_ref) = query.rref.as_deref() {
        let members = match state.system_repositories.list_for_system(system_id).await { Ok(members) => members, Err(error) => return error_response(error) };
        let Some(spec_repo) = members.iter().find(|member| member.role == SystemRepositoryRole::Spec).map(|member| member.repo_id) else {
            return (StatusCode::NOT_FOUND, "System has no SPEC repository").into_response();
        };
        let sha = match resolve_line_ref(&state, spec_repo, line_ref).await { Ok(sha) => sha, Err(response) => return *response };
        if let Err(response) = check_line_version(&sha, query.source_sha.as_deref()) { return *response; }
        let changes = match parse_line_changes(&state, spec_repo, &sha).await { Ok(changes) => changes, Err(response) => return *response };
        let Some(change) = changes.into_iter().find(|change| change.slug == slug) else { return (StatusCode::NOT_FOUND, "no such change on selected line").into_response() };
        return Json(SpecChangeResponse {
            source_repo_id: spec_repo.as_uuid(), slug: change.slug, title: change.title, proposal: change.proposal,
            created_from_sha: change.created_from_sha, archived_at: change.archived_at, deltas: change.deltas,
            tasks: change.tasks, scope: change.repository_ids, repository_changes: Vec::new(), snapshots: Vec::new(), workspaces: Vec::new(),
            source_sha: Some(sha.to_string()), line_ref: Some(line_ref.to_owned()),
        }).into_response();
    }

    let line_key = query.line_key.as_deref().unwrap_or("legacy");
    match state.spec.get_change_for_line(system_id.as_uuid(), line_key, &slug).await {
        Ok(Some(change)) => {
            let repository_changes = match state.spec.list_repository_changes_for_line(system_id.as_uuid(), line_key, &slug).await {
                Ok(rows) => rows,
                Err(e) => return error_response(e),
            };
            let mut lifecycle = Vec::with_capacity(repository_changes.len());
            for row in repository_changes {
                match state.spec.reconcile_repository_change_for_line(system_id.as_uuid(), line_key, &slug, row.repo_id).await {
                    Ok(progress) => lifecycle.push(progress),
                    Err(e) => return error_response(e),
                }
            }
            let snapshots = match state.spec.list_change_snapshots_for_line(system_id.as_uuid(), line_key, &slug).await {
                Ok(rows) => rows,
                Err(e) => return error_response(e),
            };
            let workspaces = match list_change_workspaces_for_line(&state, system_id.as_uuid(), line_key, &slug).await {
                Ok(rows) => rows,
                Err(e) => return error_response(Error::Other(format!("failed to read coordinated workspaces: {e}"))),
            };
            Json(change_response(change, lifecycle, snapshots, workspaces)).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "no such spec change").into_response(),
        Err(e) => error_response(e),
    }
}

/// `GET /systems/{id}/spec/changes/{slug}/tasks` — user-reported (2026-09):
/// "restore the history from a spec task -- agent actions, the list of
/// merge requests" had no answer anywhere a human could reach: the
/// adopted queue (`agent_task`, with its real `id`, status and links to
/// `agent_activity`/`agent_run`) existed and was correct, but only the
/// MCP tool `list_change_tasks` could read it. This is that same read,
/// over REST, grouped by readable repository -- same shape and same ACL
/// posture (a repository the caller cannot read is skipped, not merely
/// filtered from an already-fetched list, so System-level standing can
/// never be used to enumerate a task list from a repository the caller
/// has no access to).
///
/// **Named, deliberate duplication** of `agentgw::AgentGateway::list_change_tasks`'s
/// own query shape, not a second implementation of the rule: both read
/// straight through the same `state.spec`/`state.agent_tasks` store
/// methods, the same reasoning `list_change_workspaces` above already
/// documents for `get_workspace`/`get_workspace_context`.
pub async fn get_spec_change_tasks(State(state): State<AppState>, headers: HeaderMap, Path((id, slug)): Path<(Uuid, String)>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system_read(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let repository_changes = match state.spec.list_repository_changes(system_id.as_uuid(), &slug).await {
        Ok(rows) => rows,
        Err(e) => return error_response(e),
    };

    let change = match state.spec.get_change(system_id.as_uuid(), &slug).await {
        Ok(change) => change,
        Err(e) => return error_response(e),
    };
    let mut repositories = Vec::with_capacity(repository_changes.len());
    for repository_change in repository_changes {
        if state.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_err() {
            continue;
        }
        let tasks = match state.agent_tasks.list_for_repo(repository_change.repo_id, None).await {
            Ok(rows) => rows,
            Err(e) => return error_response(e),
        };
        let tasks = tasks
            .into_iter()
            .filter(|task| task.repository_change_id == Some(repository_change.id))
            .map(|task| {
                let line = task.spec_change_task_id.and_then(|id| change.as_ref()?.task(id));
                let (number, fields) = (line.and_then(|l| l.number.clone()), line.map(|l| l.fields.clone()));
                SpecChangeAdoptedTaskResponse {
                    id: task.id,
                    title: task.title,
                    status: task.status.as_str(),
                    claimed_by: task.claimed_by,
                    completed_at: task.completed_at,
                    spec_change_task_id: task.spec_change_task_id,
                    number,
                    fields,
                }
            })
            .collect();
        repositories.push(SpecChangeRepositoryTasksResponse {
            repo_id: repository_change.repo_id.as_uuid(),
            repository_change_id: repository_change.id,
            repository_change_status: repository_change.status.as_str().to_string(),
            tasks,
        });
    }

    Json(SpecChangeTasksResponse { slug, repositories }).into_response()
}

/// `GET /systems/{id}/spec/changes/{slug}/work-graph` (REQ-ENC-001): the whole graph of a change in one compact answer --
/// every package of every repository the caller may read, the dependency edges between them (across repositories too) and
/// the number of packages left out because their repository is not readable. A change the System does not have is a 404.
pub async fn get_work_graph(State(state): State<AppState>, headers: HeaderMap, Path((id, slug)): Path<(Uuid, String)>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system_read(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let repository_changes = match state.spec.list_repository_changes(system_id.as_uuid(), &slug).await {
        Ok(rows) => rows,
        Err(e) => return error_response(e),
    };
    let mut readable = std::collections::HashSet::new();
    for repository_change in repository_changes {
        if state.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_ok() {
            readable.insert(repository_change.repo_id);
        }
    }
    match state.spec.work_graph(system_id.as_uuid(), &slug, &readable).await {
        Ok(Some(graph)) => Json(graph).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, format!("no change {slug:?} in this System")).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Serialize)]
pub struct SpecChangeAdoptedTaskResponse {
    pub id: Uuid,
    pub title: String,
    pub status: &'static str,
    pub claimed_by: Option<String>,
    pub completed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Present for a task adopted from the change's own tasks.md; absent
    /// for a manually-created queue item that happens to share this
    /// `repository_change` -- never invented, since a manual task has no
    /// real spec-document counterpart to point at.
    pub spec_change_task_id: Option<Uuid>,
    /// Number and structured fields of that `tasks.md` line (REQ-SVW-001);
    /// absent exactly when `spec_change_task_id` is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<spec::TaskFields>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeRepositoryTasksResponse {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub repository_change_status: String,
    pub tasks: Vec<SpecChangeAdoptedTaskResponse>,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeTasksResponse {
    pub slug: String,
    pub repositories: Vec<SpecChangeRepositoryTasksResponse>,
}

/// Reads every `agent_workspace` opened against `(system_id, slug)`, each
/// with its per-repository branch and merge-request state.
///
/// **Named, deliberate duplication**, not an oversight: `agentgw`'s own
/// `AgentGateway::read_workspace_output` reads the same two tables for the
/// MCP-facing `get_workspace`/`get_workspace_context` tools, but as a
/// private method on an MCP-request-scoped type it is not reusable from a
/// plain REST handler without a real refactor (promoting that logic into a
/// shared store both `agentgw` and `apps/server` depend on — the same
/// shape `crates/spec`'s own `SpecStore` already is for the spec/change
/// projections). That refactor is real and worth doing, but is not this
/// task's own scope; recorded here rather than left silent so it is not
/// mistaken for an oversight later (§4b's "an acknowledged gap is a known
/// risk" applied to a small architectural duplication, not test coverage).
async fn list_change_workspaces(state: &AppState, system_id: Uuid, slug: &str) -> Result<Vec<SpecChangeWorkspaceResponse>, sqlx::Error> {
    list_change_workspaces_for_line(state, system_id, "legacy", slug).await
}

async fn list_change_workspaces_for_line(state: &AppState, system_id: Uuid, line_key: &str, slug: &str) -> Result<Vec<SpecChangeWorkspaceResponse>, sqlx::Error> {
    let pool = &state.db_pool;
    type WorkspaceRow = (Uuid, String, String, String);
    let workspaces: Vec<WorkspaceRow> = sqlx::query_as(
        "SELECT w.id, w.workspace_key, w.branch_prefix, w.status          FROM agent_workspace w JOIN spec_change c ON c.id = w.spec_change_id          WHERE c.system_id = $1 AND c.slug = $3 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = c.system_id AND selected.slug = c.slug AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2)))) ORDER BY w.created_at",
    )
    .bind(system_id)
    .bind(line_key)
    .bind(slug)
    .fetch_all(pool)
    .await?;

    let mut result = Vec::with_capacity(workspaces.len());
    for (id, workspace_key, branch_prefix, status) in workspaces {
        type RepoRow = (Uuid, Uuid, String, String, Option<String>, Option<Uuid>, Option<String>, Option<String>);
        let repo_rows: Vec<RepoRow> = sqlx::query_as(
            // Ordered by the position `scope.yaml` declared (migration
            // `0093`), not by repository id: a coordinated merge walks this
            // list and stops at the first failure, so the order an author
            // wrote is visible behaviour rather than an implementation
            // detail. `repo_id` stays the tiebreaker so the order is total
            // and stable for rows projected before `0093`.
            "SELECT awr.repo_id, awr.repository_change_id, awr.branch_name, awr.status, awr.error, awr.merge_request_id, awr.mr_status, awr.mr_error \
             FROM agent_workspace_repository awr \
             JOIN repository_change rc ON rc.id = awr.repository_change_id \
             WHERE awr.workspace_id = $1 ORDER BY rc.position, awr.repo_id",
        )
        .bind(id)
        .fetch_all(pool)
        .await?;

        let mut repositories = Vec::with_capacity(repo_rows.len());
        for (repo_id, repository_change_id, branch_name, branch_status, branch_error, merge_request_id, mr_status, mr_error) in repo_rows {
            let mr_live = match merge_request_id {
                Some(mr_id) => {
                    type MrRow = (Uuid, String, String, Option<Uuid>);
                    sqlx::query_as::<_, MrRow>("SELECT target_repo_id, target_branch, status, stacked_on_mr_id FROM merge_request WHERE id = $1")
                        .bind(mr_id)
                        .fetch_optional(pool)
                        .await?
                }
                None => None,
            };
            let (merge_request_target_repo_id, merge_request_target_branch, merge_request_status, stacked_on_mr_id) = match mr_live {
                Some((target_repo_id, target_branch, status, stacked_on)) => (Some(target_repo_id), Some(target_branch), Some(status), stacked_on),
                None => (None, None, None, None),
            };
            repositories.push(SpecChangeWorkspaceRepositoryResponse {
                repo_id,
                repository_change_id,
                branch_name,
                branch_status,
                branch_error,
                merge_request_id,
                mr_status,
                mr_error,
                merge_request_target_repo_id,
                merge_request_target_branch,
                merge_request_status,
                stacked_on_mr_id,
            });
        }
        let (readiness, outstanding) = change_set_readiness(state, &repositories).await;
        result.push(SpecChangeWorkspaceResponse { id, workspace_key, branch_prefix, status, readiness, outstanding, repositories });
    }
    Ok(result)
}

/// Task 1.3 (**REQ-AGENT-SDD-019**): a set's readiness, computed from the
/// merge requests themselves.
///
/// **Nothing here is stored, and no stored status is consulted.** That is
/// the whole requirement: a merge request merged outside this platform's own
/// set operation has to show up on the very next read, and
/// `repository_change.status` — a *declared* planning lifecycle — must never
/// be able to outvote what the merge requests actually say. The moment this
/// answer is cached anywhere, the third scenario of REQ-AGENT-SDD-019 stops
/// holding.
///
/// Each still-open merge request is judged by
/// [`crate::merge_requests::evaluate_merge_gate_for`] — the same gate the
/// real merge path runs, not a second opinion about it.
/// `POST /systems/{id}/spec/changes/{slug}/workspaces/{workspace_id}/merge`
/// — task 1.7 of `openspec/changes/cross-repo-change-set`
/// (**REQ-AGENT-SDD-022**): merges a change set as one operation.
///
/// **This is coordination, not atomicity, and the distinction is stated
/// rather than glossed over.** Each repository is an independent Git
/// merge; there is no transaction spanning them and this route never
/// pretends otherwise. It proceeds repository by repository, stops at the
/// first one it cannot merge, and reports exactly what landed and what did
/// not. A partly merged set is reported as partly merged and can be
/// resumed by calling this again — resumption falls out of reading merged
/// state live (design.md Р13) rather than from any stored progress marker.
///
/// **Refuses before touching anything when the set is not ready.** If any
/// unmerged repository is blocked, closed or has no merge request at all,
/// nothing is merged and the blocking repositories are named — merging
/// "as far as we can get" into a set that provably cannot complete only
/// makes the half-landed state larger and harder to reason about.
pub async fn merge_change_set(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, slug, workspace_id)): Path<(Uuid, String, Uuid)>,
) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system_write(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let workspaces = match list_change_workspaces(&state, system_id.as_uuid(), &slug).await {
        Ok(rows) => rows,
        Err(e) => return error_response(Error::Other(format!("failed to read coordinated workspaces: {e}"))),
    };
    let Some(workspace) = workspaces.into_iter().find(|workspace| workspace.id == workspace_id) else {
        return (StatusCode::NOT_FOUND, format!("no workspace {workspace_id} belongs to change {slug:?}")).into_response();
    };

    // Scenario 1: an unready set is refused before any repository is
    // merged, naming what blocks it. `OPEN` is the only outstanding state
    // that may proceed -- it means "mergeable, just not merged yet".
    let blocking: Vec<&SpecChangeOutstandingRepositoryResponse> = workspace.outstanding.iter().filter(|entry| entry.state != "OPEN").collect();
    if !blocking.is_empty() {
        let detail = blocking
            .iter()
            .map(|entry| format!("{} ({}): {}", entry.repo_id, entry.state, entry.reasons.join("; ")))
            .collect::<Vec<_>>()
            .join(" | ");
        return error_response(Error::Conflict(format!("this change set is not ready to merge: {detail}")));
    }

    let mut merged = Vec::new();
    let mut failed: Option<MergeChangeSetFailureResponse> = None;
    for repository in &workspace.repositories {
        // Resumable: a repository already merged is skipped, not merged
        // again. Read live, so a merge performed outside this operation
        // counts exactly the same as one performed by it.
        if repository.merge_request_status.as_deref() == Some("merged") {
            continue;
        }
        let Some(mr_id) = repository.merge_request_id else { continue };
        let repo_id = RepoId::new(repository.repo_id);
        let outcome = match state.merge_requests.get(mr_id).await {
            Ok(mr) => crate::merge_requests::merge_one(&state, &claims, repo_id, &mr).await.map(|_| ()),
            Err(e) => Err(crate::merge_requests::MergeFailure::from(e)),
        };
        match outcome {
            Ok(()) => merged.push(repository.repo_id),
            Err(e) => {
                // Scenario 2: stop here. The remaining repositories are
                // deliberately left untouched -- continuing past a failure
                // would enlarge a set that already cannot complete.
                failed = Some(MergeChangeSetFailureResponse { repo_id: repository.repo_id, merge_request_id: mr_id, reason: e.to_string() });
                break;
            }
        }
    }

    // Recomputed from the merge requests themselves, never assembled from
    // what this call happens to have done (design.md Р13) -- a set merged
    // half by this call and half elsewhere must read identically.
    let refreshed = match list_change_workspaces(&state, system_id.as_uuid(), &slug).await {
        Ok(rows) => rows.into_iter().find(|w| w.id == workspace_id),
        Err(e) => return error_response(Error::Other(format!("failed to re-read the change set: {e}"))),
    };
    let (readiness, outstanding) = match refreshed {
        Some(workspace) => (workspace.readiness, workspace.outstanding),
        None => (String::from("BLOCKED"), Vec::new()),
    };

    let status = if failed.is_some() { StatusCode::CONFLICT } else { StatusCode::OK };
    (status, Json(MergeChangeSetResponse { workspace_id, merged, failed, readiness, outstanding })).into_response()
}

#[derive(Debug, Serialize)]
pub struct MergeChangeSetResponse {
    pub workspace_id: Uuid,
    /// Repositories this call merged, in the order it merged them.
    pub merged: Vec<Uuid>,
    /// The repository the operation stopped at, if any — present exactly
    /// when the set did not fully land.
    pub failed: Option<MergeChangeSetFailureResponse>,
    /// The set's readiness *after* this call, recomputed from the merge
    /// requests. A partly merged set reads `PARTIALLY_MERGED` here and is
    /// never reported as `MERGED` (**REQ-AGENT-SDD-022**).
    pub readiness: String,
    pub outstanding: Vec<SpecChangeOutstandingRepositoryResponse>,
}

#[derive(Debug, Serialize)]
pub struct MergeChangeSetFailureResponse {
    pub repo_id: Uuid,
    pub merge_request_id: Uuid,
    pub reason: String,
}

async fn change_set_readiness(
    state: &AppState,
    repositories: &[SpecChangeWorkspaceRepositoryResponse],
) -> (String, Vec<SpecChangeOutstandingRepositoryResponse>) {
    let mut members = Vec::with_capacity(repositories.len());
    for repository in repositories {
        members.push(set_member(state, repository.repo_id, repository.merge_request_id, repository.merge_request_status.as_deref()).await);
    }
    readiness_response(&members, spec::change_set::ClosedMergeRequest::Blocks)
}

/// The facts of one member of a set, gathered for [`spec::change_set::readiness`], the one function that says what a set is (REQ-MRO-002). An open
/// merge request is judged by the real Merge Gate, the same gate the merge path runs, not a second opinion about it.
async fn set_member(state: &AppState, repo_id: Uuid, merge_request_id: Option<Uuid>, merge_request_status: Option<&str>) -> spec::change_set::SetMember {
    let mut is_draft = false;
    let gate = match (merge_request_id, merge_request_status) {
        (Some(_), Some("merged" | "closed")) => None,
        (Some(mr_id), _) => Some(match state.merge_requests.get(mr_id).await {
            Ok(mr) => {
                is_draft = mr.is_draft;
                match crate::merge_requests::evaluate_merge_gate_for(state, &mr).await {
                    Ok(decision) => spec::change_set::GateVerdict { allowed: decision.allowed, reasons: decision.reasons },
                    Err(e) => spec::change_set::GateVerdict { allowed: false, reasons: vec![format!("the merge gate could not be evaluated: {e}")] },
                }
            }
            Err(e) => spec::change_set::GateVerdict { allowed: false, reasons: vec![format!("this repository's merge request could not be read: {e}")] },
        }),
        (None, _) => None,
    };
    spec::change_set::SetMember { repo_id, merge_request_id, merge_request_status: merge_request_status.map(str::to_owned), is_draft, gate }
}

fn readiness_response(members: &[spec::change_set::SetMember], closed: spec::change_set::ClosedMergeRequest) -> (String, Vec<SpecChangeOutstandingRepositoryResponse>) {
    let (readiness, outstanding) = spec::change_set::readiness(members, closed);
    let outstanding = outstanding.into_iter().map(|entry| SpecChangeOutstandingRepositoryResponse { repo_id: entry.repo_id, state: entry.state, reasons: entry.reasons }).collect();
    (readiness, outstanding)
}

#[derive(Debug, Serialize)]
pub struct SpecChangeSetMemberResponse {
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub merge_request_id: Uuid,
    pub merge_request_status: String,
    pub target_branch: String,
}

#[derive(Debug, Serialize)]
pub struct SpecChangeSetResponse {
    pub slug: String,
    /// Computed from the merge requests by the function the sets of a workspace use too (REQ-MRO-002), never stored.
    pub readiness: String,
    /// Every merge request the change's tasks left a trace of, repository by repository in the order `scope.yaml` declared. A merge request closed
    /// without merging is listed with its status and blocks nothing (MRO-D4).
    pub members: Vec<SpecChangeSetMemberResponse>,
    pub outstanding: Vec<SpecChangeOutstandingRepositoryResponse>,
    /// Repositories of the change the caller may not read: left out of `members` and `outstanding`, counted here.
    pub omitted_repositories: usize,
}

/// The members one repository contributes to a set read from the trace: one per merge request, and a repository with no merge request that is still
/// alive has not landed yet, so it is a member without one.
async fn traced_set_members(state: &AppState, repo_id: Uuid, merge_requests: &[spec::change_set::TracedMergeRequest]) -> Vec<spec::change_set::SetMember> {
    let mut members = Vec::new();
    for merge_request in merge_requests {
        members.push(set_member(state, repo_id, Some(merge_request.id), Some(&merge_request.status)).await);
    }
    if merge_requests.iter().all(|merge_request| merge_request.status == "closed") {
        members.push(set_member(state, repo_id, None, None).await);
    }
    members
}

/// `GET /systems/{id}/spec/changes/{slug}/set` (REQ-MRO-001, REQ-MRO-002): the merge requests of a change as one set, read from the trace its tasks
/// left (`agent_provenance`, action `open_merge_request`, and the tasks' own link to a merge request), with no coordinated workspace. A change the
/// System does not have is a 404; a change with no merge request has an empty set.
pub async fn get_change_set(State(state): State<AppState>, headers: HeaderMap, Path((id, slug)): Path<(Uuid, String)>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system_read(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let repositories = match state.spec.traced_merge_requests(id, &slug).await {
        Ok(Some(repositories)) => repositories,
        Ok(None) => return (StatusCode::NOT_FOUND, format!("no change {slug:?} in this System")).into_response(),
        Err(e) => return error_response(e),
    };

    let mut members = Vec::new();
    let mut facts = Vec::new();
    let mut omitted_repositories = 0usize;
    for repository in repositories {
        let (repository_change_id, repo_id) = (repository.repository_change_id, repository.repo_id);
        if state.authorizer.enforce(&claims, Resource::Repository(RepoId::new(repo_id)), Action::Read).await.is_err() {
            omitted_repositories += 1;
            continue;
        }
        facts.extend(traced_set_members(&state, repo_id, &repository.merge_requests).await);
        for merge_request in repository.merge_requests {
            members.push(SpecChangeSetMemberResponse { repo_id, repository_change_id, merge_request_id: merge_request.id, merge_request_status: merge_request.status, target_branch: merge_request.target_branch });
        }
    }
    let (readiness, outstanding) = readiness_response(&facts, spec::change_set::ClosedMergeRequest::Ignored);
    Json(SpecChangeSetResponse { slug, readiness, members, outstanding, omitted_repositories }).into_response()
}

/// `POST /systems/{id}/spec/changes/{slug}/snapshot` — pin the current
/// default-branch tips of the SPEC repository and every repository in the
/// change scope. The request body is intentionally `{}`: callers cannot
/// choose or rewrite a baseline SHA, which keeps D16's immutability and
/// provenance meaningful.
pub async fn create_spec_change_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, slug)): Path<(Uuid, String)>,
    Query(query): Query<BrowsingLineQuery>,
    Json(_request): Json<serde_json::Value>,
) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let line_key = query.line_key.as_deref().unwrap_or("legacy");
    let inputs = match resolve_spec_change_snapshot_inputs(&state, &claims, system_id, &slug, line_key, Action::Write).await {
        Ok(inputs) => inputs,
        Err(response) => return *response,
    };

    match state.spec.create_change_snapshot(system_id.as_uuid(), line_key, &slug, &inputs).await {
        Ok(snapshots) => Json(snapshots.into_iter().map(snapshot_response).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn preview_spec_change_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, slug)): Path<(Uuid, String)>,
    Query(query): Query<BrowsingLineQuery>,
) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let line_key = query.line_key.as_deref().unwrap_or("legacy");
    match resolve_spec_change_snapshot_inputs(&state, &claims, system_id, &slug, line_key, Action::Read).await {
        Ok(inputs) => Json(serde_json::json!({
            "slug": slug,
            "line_key": line_key,
            "targets": inputs.into_iter().map(|input| serde_json::json!({
                "repo_id": input.repo_id.as_uuid(), "ref": input.target_ref, "sha": input.base_sha, "sources": input.sources.iter().map(|source| serde_json::json!({"environment": source.environment_name, "layer_index": source.layer_index, "path": source.path, "repo_id": source.repo_id.as_uuid(), "ref": source.source_ref, "sha": source.sha})).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
        })).into_response(),
        Err(response) => *response,
    }
}

async fn resolve_spec_change_snapshot_inputs(
    state: &AppState,
    claims: &auth::Claims,
    system_id: OrgId,
    slug: &str,
    line_key: &str,
    action: Action,
) -> Result<Vec<spec::ChangeSnapshotInput>, Box<Response>> {
    let org = state.organizations.get_organization(system_id).await.map_err(error_response)?;
    if org.kind != metadata::OrgKind::System {
        return Err(Box::new((StatusCode::BAD_REQUEST, format!("org {system_id} is not a System (kind = {:?})", org.kind.as_str())).into_response()));
    }
    let members = state.system_repositories.list_for_system(system_id).await.map_err(error_response)?;
    let Some(spec_repo) = members.iter().find(|member| member.role == SystemRepositoryRole::Spec) else {
        return Err(Box::new((StatusCode::CONFLICT, "this System has no spec repository (system_repository role=SPEC) to snapshot").into_response()));
    };
    state.authorizer.enforce(claims, Resource::Repository(spec_repo.repo_id), action).await.map_err(authn::forbidden)?;
    if line_key != "legacy" && line_key != "main" && (!line_key.starts_with("refs/heads/") || line_key.len() == "refs/heads/".len()) {
        return Err(Box::new((StatusCode::BAD_REQUEST, "line_key must be main, legacy, or a full refs/heads/... name").into_response()));
    }
    let targets = state.spec.list_snapshot_targets(system_id.as_uuid(), line_key, slug).await.map_err(error_response)?;
    let mut inputs = Vec::with_capacity(targets.len());
    for repo_id in targets {
        state.authorizer.enforce(claims, Resource::Repository(repo_id), action).await.map_err(authn::forbidden)?;
        let target_ref = if line_key.starts_with("refs/heads/") {
            line_key.to_owned()
        } else {
            match state.git_backend.resolve_head(repo_id).await {
                Ok(Some(branch)) if branch.starts_with("refs/heads/") => branch,
                Ok(Some(branch)) => format!("refs/heads/{}", branch.trim_start_matches("refs/heads/")),
                Ok(None) => return Err(Box::new((StatusCode::CONFLICT, format!("repository {repo_id} has no committed default branch")).into_response())),
                Err(error) => return Err(Box::new(error_response(error))),
            }
        };
        let tip = resolve_line_ref(state, repo_id, &target_ref).await?;
        let sources = resolve_snapshot_sources(state, claims, repo_id, &tip, &target_ref).await?;
        inputs.push(spec::ChangeSnapshotInput { repo_id, base_sha: tip.to_string(), target_ref, sources });
    }
    Ok(inputs)
}

async fn resolve_snapshot_sources(
    state: &AppState,
    claims: &auth::Claims,
    declaring_repo_id: RepoId,
    declaring_sha: &common::Oid,
    declaring_ref: &str,
) -> Result<Vec<spec::ChangeSnapshotSourceInput>, Box<Response>> {
    let bytes = state.git_backend.read_blob_at_path(declaring_repo_id, declaring_sha.clone(), "architecture.yaml").await.map_err(error_response)?;
    let Some(bytes) = bytes else { return Ok(Vec::new()); };
    let content = std::str::from_utf8(&bytes).map_err(|error| Box::new((StatusCode::CONFLICT, format!("architecture.yaml is not valid UTF-8: {error}")).into_response()))?;
    let model = architecture::parse(content).map_err(|error| Box::new((StatusCode::CONFLICT, format!("architecture.yaml cannot pin snapshot sources: {error}")).into_response()))?;
    let source_org_id = state.metadata.get_repository(declaring_repo_id).await.map_err(error_response)?.org_id;
    let mut sources = Vec::new();
    for environment in &model.environments {
        for (layer_index, source) in environment.sources.iter().enumerate() {
        let source_repo_id = match &source.repo {
            Some(path) => {
                let path = RepoPath::new(path).map_err(|error| Box::new((StatusCode::CONFLICT, format!("invalid architecture source repository path: {error}")).into_response()))?;
                state.metadata.resolve_path(path, source_org_id).await.map_err(error_response)?
            }
            None => declaring_repo_id,
        };
        if source_repo_id != declaring_repo_id {
            state.authorizer.enforce(claims, Resource::Repository(source_repo_id), Action::Read).await.map_err(authn::forbidden)?;
        }
        let refs = state.git_backend.list_refs(source_repo_id).await.map_err(error_response)?;
        let (source_ref, sha) = match &source.git_ref {
            Some(requested) => {
                let candidates = [format!("refs/heads/{requested}"), format!("refs/tags/{requested}"), requested.to_owned()];
                if let Some(found) = candidates.iter().find_map(|candidate| refs.iter().find(|reference| &reference.name == candidate)) {
                    (found.name.clone(), found.target.clone())
                } else {
                    let sha = common::Oid::new(requested.clone()).map_err(|_| Box::new((StatusCode::CONFLICT, format!("architecture source ref {requested:?} does not exist")).into_response()))?;
                    (format!("sha:{sha}"), sha)
                }
            }
            None if source_repo_id == declaring_repo_id => (declaring_ref.to_owned(), declaring_sha.clone()),
            None => {
                let head = state.git_backend.resolve_head(source_repo_id).await.map_err(error_response)?
                    .ok_or_else(|| Box::new((StatusCode::CONFLICT, format!("architecture source repository {source_repo_id} has no default branch")).into_response()))?;
                let branch = if head.starts_with("refs/heads/") { head } else { format!("refs/heads/{}", head.trim_start_matches("refs/heads/")) };
                let found = refs.iter().find(|reference| reference.name == branch)
                    .ok_or_else(|| Box::new((StatusCode::CONFLICT, format!("architecture source ref {branch:?} disappeared while snapshotting")).into_response()))?;
                (found.name.clone(), found.target.clone())
            }
        };
        sources.push(spec::ChangeSnapshotSourceInput { environment_name: environment.name.clone(), layer_index: layer_index as i32, path: source.path.clone(), repo_id: source_repo_id, source_ref, sha: sha.to_string() });
        }
    }
    sources.sort_by(|a, b| (&a.environment_name, a.layer_index, &a.path, a.repo_id.to_string(), &a.source_ref, &a.sha).cmp(&(&b.environment_name, b.layer_index, &b.path, b.repo_id.to_string(), &b.source_ref, &b.sha)));
    Ok(sources)
}

pub async fn confirm_spec_change_target(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, slug)): Path<(Uuid, String)>,
    Json(body): Json<ConfirmSpecChangeTargetRequest>,
) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Organization(system_id), Action::Admin).await {
        return authn::forbidden(error);
    }
    let decision = body.decision.as_deref().unwrap_or("new_generation");
    if body.reason.trim().is_empty()
        || (body.line_key != "main" && !body.line_key.starts_with("refs/heads/"))
        || !matches!(decision, "restore" | "new_generation")
    {
        return (StatusCode::BAD_REQUEST, "target confirmation needs a reason, main or a full refs/heads/... line, and decision restore or new_generation").into_response();
    }
    let change = match state.spec.get_change(system_id.as_uuid(), &slug).await {
        Ok(Some(change)) => change,
        Ok(None) => return (StatusCode::NOT_FOUND, "no such legacy spec change").into_response(),
        Err(error) => return error_response(error),
    };
    let snapshots = match state.spec.list_change_snapshots(system_id.as_uuid(), &slug).await {
        Ok(snapshots) => snapshots,
        Err(error) => return error_response(error),
    };
    // D-02: a change that never had a snapshot is still confirmable from the
    // scope the importer recorded. The only known base there is the change's
    // source commit, so the fast-forward check applies to that repository and
    // the other scope repositories are pinned at their observed tips.
    let mut decisions = Vec::with_capacity(snapshots.len());
    let mut restorations = Vec::with_capacity(snapshots.len());
    let scope: Vec<RepoId> = if snapshots.is_empty() {
        match state.spec.change_scope(system_id.as_uuid(), &slug).await {
            Ok(scope) if !scope.is_empty() => scope,
            Ok(_) => return (StatusCode::CONFLICT, "owner confirmation requires at least one repository in the change scope").into_response(),
            Err(error) => return error_response(error),
        }
    } else {
        snapshots.iter().map(|snapshot| snapshot.repo_id).collect()
    };
    for repo_id in &scope {
        if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(*repo_id), Action::Write).await {
            return authn::forbidden(error);
        }
    }
    let repo_ids: Vec<Uuid> = scope.iter().map(|repo_id| repo_id.as_uuid()).collect();
    let _ref_lock = match metadata::ref_lock::acquire_many(&state.db_pool, &repo_ids).await {
        Ok(lock) => lock,
        Err(error) => return error_response(Error::Other(format!("failed to lock target refs: {error}"))),
    };
    for repo_id in scope {
        let target_ref = if body.line_key.starts_with("refs/heads/") {
            body.line_key.clone()
        } else {
            match state.git_backend.resolve_head(repo_id).await {
                Ok(Some(branch)) if branch.starts_with("refs/heads/") => branch,
                Ok(Some(branch)) => format!("refs/heads/{}", branch.trim_start_matches("refs/heads/")),
                Ok(None) => return (StatusCode::CONFLICT, format!("repository {repo_id} has no default branch")).into_response(),
                Err(error) => return error_response(error),
            }
        };
        let tip = match resolve_line_ref(&state, repo_id, &target_ref).await {
            Ok(tip) => tip,
            Err(response) => return *response,
        };
        let base_sha = snapshots
            .iter()
            .find(|snapshot| snapshot.repo_id == repo_id)
            .map(|snapshot| snapshot.base_sha.clone())
            .or_else(|| (repo_id == change.source_repo_id).then(|| change.created_from_sha.clone()));
        if let Some(base_sha) = base_sha {
            let base = match common::Oid::new(base_sha) {
                Ok(base) => base,
                Err(_) => return (StatusCode::CONFLICT, format!("repository {repo_id} has no verifiable Git SHA")).into_response(),
            };
            match state.git_backend.merge_base(repo_id, base.clone(), tip.clone(), None).await {
                Ok(merge_base) if merge_base == base => {},
                _ => return (StatusCode::CONFLICT, format!("target {target_ref} is not a fast-forward continuation of repository {repo_id}'s known base")).into_response(),
            }
        }
        if decision == "restore" {
            type Binding = (Uuid, String, Option<String>);
            let binding: Option<Binding> = match sqlx::query_as(
                "SELECT binding.id, binding.ref_name, binding.observed_sha FROM system_line_binding_generation binding \
                 JOIN system_line line ON line.id = binding.line_id \
                 WHERE line.system_id = $1 AND line.line_key = $2 AND binding.repo_id = $3 AND binding.is_current",
            ).bind(system_id.as_uuid()).bind(&body.line_key).bind(repo_id.as_uuid()).fetch_optional(&state.db_pool).await {
                Ok(binding) => binding,
                Err(error) => return error_response(Error::Other(format!("failed to inspect target generation for restoration: {error}"))),
            };
            let Some((generation_id, bound_ref, Some(previous_sha))) = binding else {
                return (StatusCode::CONFLICT, format!("repository {repo_id} has no observed generation to restore")).into_response();
            };
            if bound_ref != target_ref {
                return (StatusCode::CONFLICT, format!("current generation in repository {repo_id} is bound to {bound_ref}, not {target_ref}")).into_response();
            }
            let previous = match common::Oid::new(previous_sha.clone()) {
                Ok(previous) => previous,
                Err(_) => return (StatusCode::CONFLICT, format!("repository {repo_id} has no valid observed SHA to restore")).into_response(),
            };
            match state.git_backend.merge_base(repo_id, previous.clone(), tip.clone(), None).await {
                Ok(merge_base) if merge_base == previous => {}
                _ => return (StatusCode::CONFLICT, format!("target {target_ref} is not a fast-forward continuation of the observed generation in repository {repo_id}")).into_response(),
            }
            restorations.push(spec::BindingRestoreDecisionInput {
                target: spec::FutureTargetDecisionInput { repo_id, target_ref: target_ref.clone(), observed_sha: tip.to_string() },
                generation_id,
                expected_observed_sha: previous_sha,
            });
        }
        decisions.push(spec::FutureTargetDecisionInput { repo_id, target_ref, observed_sha: tip.to_string() });
    }
    let historical_mrs = match state.spec.list_change_merge_request_targets(system_id.as_uuid(), &slug).await {
        Ok(rows) => rows,
        Err(error) => return error_response(error),
    };
    for (repo_id, branch) in historical_mrs {
        let expected_ref = if branch.starts_with("refs/heads/") { branch } else { format!("refs/heads/{branch}") };
        if !decisions.iter().any(|target| target.repo_id == repo_id && target.target_ref == expected_ref) {
            return (StatusCode::CONFLICT, format!("saved merge requests target a different branch in repository {repo_id}; this change cannot be retargeted automatically")).into_response();
        }
    }
    let result = if decision == "restore" {
        state.spec.restore_binding_generation(system_id.as_uuid(), &slug, &body.line_key, &claims.subject, &body.reason, &restorations).await
    } else {
        state.spec.confirm_future_target(system_id.as_uuid(), &slug, &body.line_key, &claims.subject, &body.reason, &decisions).await
    };
    if let Err(error) = result {
        return error_response(error);
    }
    Json(serde_json::json!({"spec_change_id": change.slug, "line_key": body.line_key, "decision": decision, "targets": decisions.into_iter().map(|target| serde_json::json!({"repo_id": target.repo_id.as_uuid(), "ref": target.target_ref, "sha": target.observed_sha})).collect::<Vec<_>>()})).into_response()
}

/// `POST /systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt`
/// materializes the source checklist into the selected repository's queue.
/// The approval fence, the pinned-commit content check and the queue
/// materialization run in the shared adoption service (`agentgw::adoption`), the
/// same path the MCP tool `adopt_spec_change` calls, so the two surfaces cannot
/// disagree (managed-agent-operability 4.1, D3). An optional JSON body may pin
/// the commit the caller previewed; any other value is refused instead of
/// adopted, so a stale preview can never silently apply.
pub async fn adopt_spec_change(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((system_id, slug, repo_id)): Path<(Uuid, String, Uuid)>,
    body: Option<Json<agentgw::adoption::AdoptionApplyPin>>,
) -> Response {
    let system_id = OrgId::new(system_id);
    let claims = match authorize_system_write(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let repo_id = RepoId::new(repo_id);
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }
    let source = adoption_source(&state);
    match agentgw::adoption::apply_adoption(&source, &claims.subject, system_id.as_uuid(), &slug, repo_id, body.map(|Json(pin)| pin)).await {
        Ok(applied) => Json(SpecChangeAdoptionResponse {
            repo_id: applied.repository_change.repo_id.as_uuid(),
            repository_change_id: applied.repository_change.id,
            repository_change_status: applied.repository_change.status,
            tasks: applied.tasks.into_iter().map(crate::agent_tasks::AgentTaskResponse::from).collect(),
        })
        .into_response(),
        Err(error) => error_response(error),
    }
}

/// `GET /systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adoption-preview`
/// answers what adopting would do before it does it: the pinned identity, the
/// DAG diff (added, existing, orphaned, dependency edges) and the blockers.
/// Read-only, and the same reading the MCP tool `preview_spec_change_adoption`
/// runs — one answer, not two copies (managed-agent-operability 4.1, D3).
pub async fn preview_spec_change_adoption(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((system_id, slug, repo_id)): Path<(Uuid, String, Uuid)>,
) -> Response {
    let system_id = OrgId::new(system_id);
    let claims = match authorize_system_read(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let repo_id = RepoId::new(repo_id);
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(error);
    }
    let source = adoption_source(&state);
    match agentgw::adoption::preview_adoption(&source, system_id.as_uuid(), &slug, repo_id).await {
        Ok(preview) => Json(preview).into_response(),
        Err(error) => error_response(error),
    }
}

/// The borrowed handles both adoption surfaces pass into the shared service.
fn adoption_source(state: &AppState) -> agentgw::adoption::AdoptionSourceCtx<'_> {
    agentgw::adoption::AdoptionSourceCtx {
        spec: &state.spec,
        metadata: state.metadata.as_ref(),
        agent_tasks: state.agent_tasks.as_ref(),
        merge_requests: state.merge_requests.as_ref(),
        git_backend: state.git_backend.as_ref(),
        db_pool: &state.db_pool,
    }
}

// -----------------------------------------------------------------------
// `POST /systems/{id}/spec/requirement-ids` (task 9a-6) — see this
// module's own doc for the authorization posture.
// -----------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AllocateRequirementIdsQuery {
    /// `#[serde(default)]`, not required: a required field would fail
    /// axum's own `Query` extraction on a request with no query string at
    /// all, short-circuiting *before* this handler's own auth check ever
    /// runs — `search_api::SearchCommitsQuery`'s own doc has the fuller
    /// version of this reasoning. The empty-string case is rejected below,
    /// after authentication, by the same `spec::validate_allocation_prefix`
    /// check a nonsense prefix would hit anyway.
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

    if let Err(message) = validate_allocation_prefix(&query.prefix) {
        return (StatusCode::BAD_REQUEST, message).into_response();
    }
    let count = match validate_allocation_count(query.count) {
        Ok(count) => count,
        Err(message) => return (StatusCode::BAD_REQUEST, message).into_response(),
    };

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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::projection_status;

    #[test]
    fn spec_projection_status_does_not_confuse_empty_with_pending() {
        assert_eq!(projection_status(false, Some("head"), None, None), "empty");
        assert_eq!(projection_status(true, Some("head"), None, None), "pending");
        assert_eq!(projection_status(true, Some("head"), Some("old"), None), "pending");
        assert_eq!(projection_status(true, Some("head"), Some("head"), None), "ready");
        assert_eq!(projection_status(true, Some("head"), Some("head"), Some("duplicate id")), "error");
        assert_eq!(projection_status(false, None, None, None), "empty");
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct MergeSetRequest {
    /// Merge this repository alone, once the repositories it waits for have merged. Absent: merge the whole set.
    #[serde(default)]
    pub repo_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct MergeSetResponse {
    pub slug: String,
    /// The order the set merges in: the dependencies between the repositories, then `position` (REQ-MRO-003).
    pub order: Vec<Uuid>,
    /// Repositories this call merged, in the order it merged them.
    pub merged: Vec<Uuid>,
    /// The repository the operation stopped at, present exactly when it stopped. The ones merged before it stay merged: the operation is not atomic.
    pub failed: Option<MergeChangeSetFailureResponse>,
    /// Read again from the merge requests after the call.
    pub readiness: String,
    pub outstanding: Vec<SpecChangeOutstandingRepositoryResponse>,
}

/// `POST /systems/{id}/spec/changes/{slug}/set/merge` (REQ-MRO-003, REQ-MRO-004): merges the set read from the trace, for a human. Nothing is merged
/// unless the whole set is ready and every merge request is mergeable now; then the repositories merge in the order of the dependencies between them,
/// the operation stops at the first one that cannot merge and does not touch the rest, and a repeat skips what has merged. It is not atomic and rolls
/// nothing back. With `repo_id` only that repository merges, and only once the repositories it waits for have. There is no MCP tool for this (MRO-D5).
pub async fn merge_traced_set(State(state): State<AppState>, headers: HeaderMap, Path((id, slug)): Path<(Uuid, String)>, Json(request): Json<MergeSetRequest>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system_write(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let (Ok(Some(spec_change_id)), Ok(Some(repositories))) = (state.spec.change_id(id, &slug).await, state.spec.traced_merge_requests(id, &slug).await) else {
        return (StatusCode::NOT_FOUND, format!("no change {slug:?} in this System")).into_response();
    };
    // A set the caller cannot see whole cannot be judged ready: the repository left out could be the one that blocks.
    for repository in &repositories {
        if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(RepoId::new(repository.repo_id)), Action::Read).await {
            return authn::forbidden(e);
        }
    }
    if let Some(wanted) = request.repo_id
        && !repositories.iter().any(|repository| repository.repo_id == wanted)
    {
        return (StatusCode::NOT_FOUND, format!("repository {wanted} is not in the set of change {slug:?}")).into_response();
    }

    let (readiness, outstanding) = traced_set_readiness(&state, &repositories).await;
    let blocking: Vec<String> = outstanding.iter().filter(|entry| entry.state != "OPEN").map(|entry| format!("{} ({}): {}", entry.repo_id, entry.state, entry.reasons.join("; "))).collect();
    if !blocking.is_empty() {
        return error_response(Error::Conflict(format!("this change set is not ready to merge: {}", blocking.join(" | "))));
    }
    let by_position: Vec<Uuid> = repositories.iter().map(|repository| repository.repo_id).collect();
    let edges = match state.spec.merge_edges(spec_change_id).await {
        Ok(edges) => edges,
        Err(e) => return error_response(e),
    };
    let Some(order) = spec::merge_order::merge_order(&by_position, &edges) else {
        return error_response(Error::Conflict("the dependencies between the repositories of this change form a cycle, so the set has no merge order".into()));
    };

    // A repository has landed when it has merged and nothing of it is still open.
    let landed: std::collections::HashSet<Uuid> = repositories
        .iter()
        .filter(|repository| repository.merge_requests.iter().any(|mr| mr.status == "merged") && repository.merge_requests.iter().all(|mr| mr.status != "open"))
        .map(|repository| repository.repo_id)
        .collect();
    if let Some(wanted) = request.repo_id {
        let first = spec::merge_order::merge_first(wanted, &edges, &order, &landed);
        if !first.is_empty() {
            let names = first.iter().map(Uuid::to_string).collect::<Vec<_>>().join(", ");
            return error_response(Error::Conflict(format!("repository {wanted} waits for other repositories of this change; merge first: {names}")));
        }
    }

    let mut merged = Vec::new();
    let mut failed = None;
    'repositories: for repo_id in order.iter().filter(|repo_id| request.repo_id.is_none_or(|wanted| wanted == **repo_id)) {
        let Some(repository) = repositories.iter().find(|repository| repository.repo_id == *repo_id) else { continue };
        let mut merged_here = false;
        for merge_request in repository.merge_requests.iter().filter(|mr| mr.status == "open") {
            let outcome = match state.merge_requests.get(merge_request.id).await {
                Ok(mr) => crate::merge_requests::merge_one(&state, &claims, RepoId::new(*repo_id), &mr).await.map(|_| ()),
                Err(e) => Err(crate::merge_requests::MergeFailure::from(e)),
            };
            match outcome {
                Ok(()) => merged_here = true,
                Err(e) => {
                    failed = Some(MergeChangeSetFailureResponse { repo_id: *repo_id, merge_request_id: merge_request.id, reason: e.to_string() });
                    break 'repositories;
                }
            }
        }
        if merged_here {
            merged.push(*repo_id);
        }
    }

    // Read again from the merge requests, never assembled from what this call did: a merge done elsewhere in between reads the same.
    let (readiness, outstanding) = match state.spec.traced_merge_requests(id, &slug).await {
        Ok(Some(repositories)) => traced_set_readiness(&state, &repositories).await,
        _ => (readiness, outstanding),
    };
    let status = if failed.is_some() { StatusCode::CONFLICT } else { StatusCode::OK };
    (status, Json(MergeSetResponse { slug, order, merged, failed, readiness, outstanding })).into_response()
}

async fn traced_set_readiness(state: &AppState, repositories: &[spec::change_set::RepositoryMergeRequests]) -> (String, Vec<SpecChangeOutstandingRepositoryResponse>) {
    let mut facts = Vec::new();
    for repository in repositories {
        facts.extend(traced_set_members(state, repository.repo_id, &repository.merge_requests).await);
    }
    readiness_response(&facts, spec::change_set::ClosedMergeRequest::Ignored)
}
