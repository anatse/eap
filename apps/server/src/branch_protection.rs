//! `branch_protection` admin API (P1-7, `ARCHITECTURE.md` §4.4a —
//! "repository/branch policy answers 'what can they do to this ref'").
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/branch-protection` | `admin` on the repo |
//! | `POST /repos/{id}/branch-protection` | `admin` on the repo |
//! | `DELETE /repos/{id}/branch-protection/{rule_id}` | `admin` on the repo |
//!
//! `admin` (not `write`) for all three, matching the role ladder's own
//! definition — "structural changes ... inside an org" already covers
//! creating/moving/renaming; a repo's branch-protection policy is the same
//! class of structural change, one level down. The actual rejection matrix
//! this configures (direct push / force push / the `admin`-holder override)
//! is enforced separately, in `hooks::branch_protection_check`, called from
//! the `pre-receive` hook — this module is only the CRUD surface.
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
        }
    }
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
    match state.branch_protection.list_rules(repo_id).await {
        Ok(rules) => Json(rules.into_iter().map(BranchProtectionResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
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
        .create_rule(Uuid::new_v4(), repo_id, &req.pattern, req.block_direct_push, req.block_force_push, req.required_approvals)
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
                    {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            tracing::warn!(error = %e, repo_id = %repo_id, "failed to remove the branch-protection marker file after the last rule was deleted -- pre-receive will keep failing closed on an unreachable check for this repo");
                        }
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
