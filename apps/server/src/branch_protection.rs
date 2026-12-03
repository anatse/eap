//! `branch_protection` admin API (P1-7, `ARCHITECTURE.md` §4.4a —
//! "repository/branch policy answers 'what can they do to this ref'").
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/branch-protection` | `admin` on the repo |
//! | `POST /repos/{id}/branch-protection` | `admin` on the repo |
//! | `DELETE /repos/{id}/branch-protection/{rule_id}` | `admin` on the repo |
//! | `GET /orgs/{id}/branch-protection-defaults` | `admin` on the org |
//! | `POST /orgs/{id}/branch-protection-defaults` | `admin` on the org |
//! | `DELETE /orgs/{id}/branch-protection-defaults/{rule_id}` | `admin` on the org |
//!
//! `admin` (not `write`) for all three repo routes, matching the role
//! ladder's own definition — "structural changes ... inside an org" already
//! covers creating/moving/renaming; a repo's branch-protection policy is the
//! same class of structural change, one level down. `admin` on the org for
//! the default routes too, for the identical reason one level up the tree —
//! not `grant` (`role_bindings.rs`'s own narrower bar), since a branch-
//! protection default cannot let a principal escalate its own role, unlike
//! a role binding.
//!
//! **Org-level defaults, inherited down the org tree** (backlog item,
//! `tasks/impr_and_errors.md`'s own "Наброски" list item 6): a repository
//! under an org's own subtree inherits that org's default for a pattern
//! unless the repository declares its own rule for the identical pattern —
//! see [`metadata::branch_protection::PostgresBranchProtectionRepository::list_effective_rules`]'s
//! own doc for the exact nearest-ancestor-wins resolution, reused
//! unchanged by both [`evaluate_ref_updates`] and the Merge Gate
//! (`apps/server::merge_requests`'s own `required_approvals`/
//! `required_human_approvals` lookup). `GET /repos/{id}/branch-protection`
//! surfaces both halves separately (`rules`: this repo's own; `inherited`:
//! what it additionally inherits, each entry naming which org path it
//! came from and whether a repo-level rule shadows it) — a human/agent
//! looking at one repository can see the *effective* policy, not just the
//! rows this repository itself declared.
//!
//! **The actual rejection matrix** (direct push / force push / the
//! `admin`-holder override) is [`evaluate_ref_updates`] below — NF-14,
//! extracted out of `hooks::branch_protection_check`'s own handler body
//! (where it used to live inline, the only place it could ever be called
//! from) so a future REST ref-mutator (branch create/delete, `NF-16`)
//! enforces this *same* function rather than a second hand-written copy
//! that could silently drift from what a real `git push` actually allows.
//!
//! Rules are **not** editable in place, same reasoning as role bindings
//! (`role_bindings.rs`): change one by deleting and re-creating it.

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
use git::QuarantineObjectDirs;
use metadata::BranchProtection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateBranchProtectionRequest {
    /// A branch name, or a branch-name prefix ending in `*` (`release/*`)
    /// — see `metadata::BranchProtection::matches` for exactly what this
    /// does and does not match.
    pub pattern: String,
    /// Block *every* push to a matching branch, fast-forward included,
    /// unless the pusher holds `admin`. Defaults to `false` — protecting a
    /// branch usually means "don't let it be force-pushed or deleted," not
    /// "nobody but an admin may touch it at all."
    #[serde(default)]
    pub block_direct_push: bool,
    /// Block force-pushes and deletions to a matching branch, unless the
    /// pusher holds `admin`. Defaults to `true` — the single most common
    /// reason to protect a branch at all.
    #[serde(default = "default_true")]
    pub block_force_push: bool,
    /// P2-5: the minimum number of `approved` `mr_review` rows an MR
    /// targeting a matching branch needs. Defaults to `0` (no
    /// requirement — unchanged behavior for every rule created before
    /// this field existed). Counting/comparing is P2-5's job; actually
    /// refusing to merge below it is P2-9's Merge Gate, not this route.
    #[serde(default)]
    pub required_approvals: i32,
    /// NF-41 (§5.3's own gate note: "ship the conservative schema now").
    /// `required_approvals`'s own sibling, same "add the field now,
    /// enforce later" precedent. Defaults to `0`. **Inert**: recorded and
    /// returned, not yet consulted by the Merge Gate — see
    /// `metadata::BranchProtection::required_human_approvals`'s own doc.
    #[serde(default)]
    pub required_human_approvals: i32,
    /// GitHub/Bitbucket-style "restrict who can push" -- subjects allowed
    /// to bypass `block_direct_push`/`block_force_push` without needing
    /// full repo `admin`. Same grammar `POST /orgs/{id}/role-bindings`
    /// already accepts: a bare identity subject, or `team:
    /// <keycloak_group_id>` (resolved live against Keycloak -- see
    /// [`is_pusher_allowed`]). Defaults to empty, meaning no restriction
    /// beyond the two boolean flags above.
    #[serde(default)]
    pub allowed_pushers: Vec<String>,
    /// Explicit CI contexts required by the Merge Gate. Empty preserves the
    /// legacy behavior of evaluating every reported check.
    #[serde(default)]
    pub required_check_contexts: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct BranchProtectionResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub pattern: String,
    pub block_direct_push: bool,
    pub block_force_push: bool,
    pub required_approvals: i32,
    pub required_human_approvals: i32,
    pub allowed_pushers: Vec<String>,
    pub required_check_contexts: Vec<String>,
}

impl From<BranchProtection> for BranchProtectionResponse {
    fn from(r: BranchProtection) -> Self {
        Self {
            id: r.id,
            repo_id: r.repo_id.as_uuid(),
            pattern: r.pattern,
            block_direct_push: r.block_direct_push,
            block_force_push: r.block_force_push,
            required_approvals: r.required_approvals,
            required_human_approvals: r.required_human_approvals,
            allowed_pushers: r.allowed_pushers,
            required_check_contexts: r.required_check_contexts,
        }
    }
}

/// Same request shape a repo-level rule already uses — an org-level
/// default has no field a repo-level rule doesn't (no `org_id`; that's the
/// path's own `{id}`), so this is reused verbatim rather than duplicated.
pub type CreateOrgBranchProtectionDefaultRequest = CreateBranchProtectionRequest;

#[derive(Debug, Serialize)]
pub struct OrgBranchProtectionDefaultResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    pub pattern: String,
    pub block_direct_push: bool,
    pub block_force_push: bool,
    pub required_approvals: i32,
    pub required_human_approvals: i32,
    pub allowed_pushers: Vec<String>,
    pub required_check_contexts: Vec<String>,
}

impl From<metadata::OrgBranchProtectionDefault> for OrgBranchProtectionDefaultResponse {
    fn from(d: metadata::OrgBranchProtectionDefault) -> Self {
        Self {
            id: d.id,
            org_id: d.org_id.as_uuid(),
            pattern: d.pattern,
            block_direct_push: d.block_direct_push,
            block_force_push: d.block_force_push,
            required_approvals: d.required_approvals,
            required_human_approvals: d.required_human_approvals,
            allowed_pushers: d.allowed_pushers,
            required_check_contexts: d.required_check_contexts,
        }
    }
}

/// One entry of `GET /repos/{id}/branch-protection`'s own `inherited`
/// list — an org default this repository would apply, named by the org
/// path it came from, and flagged when a repo-level rule shadows it (the
/// rule still shows up in `rules` above; this is just the visible
/// "why doesn't the inherited one apply" answer).
#[derive(Debug, Serialize)]
pub struct InheritedBranchProtectionResponse {
    #[serde(flatten)]
    pub default: OrgBranchProtectionDefaultResponse,
    pub org_path: String,
    pub shadowed_by_repo_rule: bool,
}

impl From<metadata::InheritedBranchProtectionDefault> for InheritedBranchProtectionResponse {
    fn from(e: metadata::InheritedBranchProtectionDefault) -> Self {
        Self { default: OrgBranchProtectionDefaultResponse::from(e.default), org_path: e.org_path, shadowed_by_repo_rule: e.shadowed_by_repo_rule }
    }
}

#[derive(Debug, Serialize)]
pub struct BranchProtectionListResponse {
    pub rules: Vec<BranchProtectionResponse>,
    pub inherited: Vec<InheritedBranchProtectionResponse>,
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "branch-protection API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Authenticates, then requires `admin` on repo `id` — the one place every
/// branch-protection route's gate is written, mirroring `orgs::authorize`.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(id), Action::Admin)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn list_rules(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let rules = match state.branch_protection.list_rules(repo_id).await {
        Ok(rules) => rules,
        Err(e) => return error_response(e),
    };
    let inherited = match state.branch_protection.list_inherited_defaults(repo_id).await {
        Ok(inherited) => inherited,
        Err(e) => return error_response(e),
    };
    Json(BranchProtectionListResponse {
        rules: rules.into_iter().map(BranchProtectionResponse::from).collect(),
        inherited: inherited.into_iter().map(InheritedBranchProtectionResponse::from).collect(),
    })
    .into_response()
}

pub async fn create_rule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateBranchProtectionRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.pattern.is_empty() {
        return error_response(Error::InvalidInput("pattern must not be empty".to_string()));
    }

    // Finding 4 (2026-07-30 review), user's call: forbid at the edge,
    // matching Finding 5's fix and the earlier review's Finding-8
    // precedent. `CasbinAuthorizer::enforce` returns
    // `Ok(Decision::AllowedUnscoped)` -- not an error -- for any org-less
    // repo, so the `admin` check above (`.is_ok()`, in `hooks::
    // branch_protection_check`) is true for every authenticated caller on
    // one, and this repo's rules would bind nobody: a working admin API
    // that silently enforces nothing. Refusing to create a rule here at
    // all is cheaper and more honest than evaluating rules against an
    // "admin" nobody holds.
    match state.metadata.get_repository(repo_id).await {
        Ok(repository) if repository.org_id.is_none() => {
            return error_response(Error::InvalidInput(
                "branch protection cannot be configured on a repository with no organization -- \
                 org-less repositories have no admin distinct from any other authenticated caller, \
                 so a rule here would bind nobody"
                    .to_string(),
            ));
        }
        Ok(_) => {}
        Err(e) => return error_response(e),
    }

    match state
        .branch_protection
        .create_rule(
            Uuid::new_v4(),
            repo_id,
            &req.pattern,
            req.block_direct_push,
            req.block_force_push,
            req.required_approvals,
            req.required_human_approvals,
            &req.required_check_contexts,
            &req.allowed_pushers,
        )
        .await
    {
        Ok(rule) => {
            // Finding 10 (2026-07-30 review): mark this repo as protected on
            // disk, best-effort. If this write fails, `pre-receive` won't
            // know to fail closed on an unreachable check for THIS rule --
            // logged loudly rather than surfaced as a 500, since the rule
            // itself is already durably created in Postgres and returning
            // an error here would falsely suggest it wasn't.
            if let Err(e) = tokio::fs::write(state.storage.repo_dir(repo_id).join(storage::BRANCH_PROTECTION_MARKER_FILE), b"1")
                .await
            {
                tracing::error!(error = %e, repo_id = %repo_id, "failed to write the branch-protection marker file -- pre-receive will fail OPEN on an unreachable check for this repo until this is fixed");
            }
            // Worth an INFO line even before the P1-13 audit service exists
            // — same reasoning as role_bindings.rs: this is an event that
            // changes what's allowed to happen to a repository.
            tracing::info!(
                actor = %claims.subject, repo_id = %repo_id, pattern = %rule.pattern,
                block_direct_push = rule.block_direct_push, block_force_push = rule.block_force_push,
                "branch protection rule created"
            );
            (StatusCode::CREATED, Json(BranchProtectionResponse::from(rule))).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn delete_rule(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, rule_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    match state.branch_protection.delete_rule(repo_id, rule_id).await {
        Ok(()) => {
            // Finding 10: once the last rule is gone, this repo is no
            // longer protected -- an unreachable check should go back to
            // failing open for it. Leaving a stale marker is the safe
            // failure direction (over-cautious, not under-), so only remove
            // it when `list_rules` confirms none remain, and only warn (not
            // fail the request) if the removal itself has trouble.
            match state.branch_protection.list_rules(repo_id).await {
                Ok(rules) if rules.is_empty() => {
                    if let Err(e) =
                        tokio::fs::remove_file(state.storage.repo_dir(repo_id).join(storage::BRANCH_PROTECTION_MARKER_FILE)).await
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::warn!(error = %e, repo_id = %repo_id, "failed to remove the branch-protection marker file after the last rule was deleted -- pre-receive will keep failing closed on an unreachable check for this repo");
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, repo_id = %repo_id, "failed to re-check remaining branch-protection rules after a delete"),
            }
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, rule_id = %rule_id, "branch protection rule deleted");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---------------------------------------------------------------------
// Org-level defaults (backlog item 6): the same three-verb CRUD shape as
// the repo-level rules above, `org_id` instead of `repo_id`. No on-disk
// marker file here -- see `metadata::branch_protection::
// list_effective_rules`'s own doc for why an org default doesn't get the
// repo-level rules' offline fail-closed guarantee, a real, named v1 gap.
// ---------------------------------------------------------------------

/// Authenticates, then requires `admin` on org `id` -- the org-level
/// mirror of [`authorize`] above.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize_org(state: &AppState, headers: &HeaderMap, id: common::OrgId) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Organization(id), Action::Admin).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn list_org_defaults(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let org_id = common::OrgId::new(id);
    if let Err(response) = authorize_org(&state, &headers, org_id).await {
        return response;
    }
    match state.branch_protection.list_org_defaults(org_id).await {
        Ok(defaults) => Json(defaults.into_iter().map(OrgBranchProtectionDefaultResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn create_org_default(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateOrgBranchProtectionDefaultRequest>,
) -> impl IntoResponse {
    let org_id = common::OrgId::new(id);
    let claims = match authorize_org(&state, &headers, org_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.pattern.is_empty() {
        return error_response(Error::InvalidInput("pattern must not be empty".to_string()));
    }

    match state
        .branch_protection
        .create_org_default(
            Uuid::new_v4(),
            org_id,
            &req.pattern,
            req.block_direct_push,
            req.block_force_push,
            req.required_approvals,
            req.required_human_approvals,
            &req.required_check_contexts,
            &req.allowed_pushers,
        )
        .await
    {
        Ok(default) => {
            // Worth an INFO line for the identical reason `create_rule`'s
            // own already is: this changes what's allowed to happen to
            // every repository under this org's own subtree, not just one.
            tracing::info!(
                actor = %claims.subject, org_id = %org_id, pattern = %default.pattern,
                block_direct_push = default.block_direct_push, block_force_push = default.block_force_push,
                "org-level branch protection default created"
            );
            (StatusCode::CREATED, Json(OrgBranchProtectionDefaultResponse::from(default))).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn delete_org_default(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, rule_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let org_id = common::OrgId::new(id);
    let claims = match authorize_org(&state, &headers, org_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    match state.branch_protection.delete_org_default(org_id, rule_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, org_id = %org_id, rule_id = %rule_id, "org-level branch protection default deleted");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---------------------------------------------------------------------
// Enforcement (NF-14): the shared rejection matrix
// ---------------------------------------------------------------------
//
// Moved to `auth::branch_protection` so `crates/agentgw`'s own MCP
// `delete_branch` tool can enforce the identical rejection matrix a real
// `git push --delete` and this REST route already do, rather than a
// second hand-written copy that could silently drift from it. Re-exported
// here unchanged so every existing call site in this crate
// (`branches.rs`, `hooks.rs`'s own real `pre-receive` handler,
// `architecture_edit.rs`, `releases.rs`) needed zero changes.
pub use auth::branch_protection::{RefUpdate, RefUpdateDecision, RefUpdateRejectionReason};

/// Thin `&AppState`-shaped wrapper over `auth::branch_protection::
/// evaluate_ref_updates` — see that function's own doc for the actual
/// rejection matrix.
pub async fn evaluate_ref_updates(
    state: &AppState,
    repo_id: RepoId,
    pusher_subject: &str,
    updates: &[RefUpdate],
    quarantine: Option<QuarantineObjectDirs>,
) -> common::Result<RefUpdateDecision> {
    auth::branch_protection::evaluate_ref_updates(
        state.branch_protection.as_ref(),
        state.git_backend.as_ref(),
        state.authorizer.as_ref(),
        &state.keycloak,
        repo_id,
        pusher_subject,
        updates,
        quarantine,
    )
    .await
}
