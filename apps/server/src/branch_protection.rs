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
//! class of structural change, one level down.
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
use common::{Error, Oid, RepoId};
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
        .create_rule(
            Uuid::new_v4(),
            repo_id,
            &req.pattern,
            req.block_direct_push,
            req.block_force_push,
            req.required_approvals,
            req.required_human_approvals,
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

// ---------------------------------------------------------------------
// Enforcement (NF-14): the shared rejection matrix
// ---------------------------------------------------------------------

/// One `<old> <new> <ref>` update -- the same three fields a real
/// `pre-receive` push reports on its own stdin, one line per updated
/// ref. Generalized so a future REST ref-mutator (a branch delete, say)
/// can describe its own single synthetic update in the identical shape
/// and run it through the identical policy in [`evaluate_ref_updates`].
#[derive(Debug, Clone)]
pub struct RefUpdate {
    pub old: String,
    pub new: String,
    pub refname: String,
}

/// Why [`evaluate_ref_updates`] denied an update -- lets a caller phrase a
/// more specific error than one generic "admin required" message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefUpdateRejectionReason {
    /// `block_direct_push`/`block_force_push` governs this update, the
    /// rule has no `allowed_pushers` list (or none of the update's
    /// history matters -- see [`evaluate_ref_updates`]'s own doc), and
    /// `pusher_subject` doesn't hold `admin`.
    PolicyRequiresAdmin,
    /// The rule's `allowed_pushers` is non-empty, and `pusher_subject` is
    /// neither an `admin`-holder nor named in it (directly, or via
    /// `team:` membership).
    NotAnAllowedPusher,
}

/// A rejected update -- carries exactly what a caller needs to build its
/// own error response (the hook's `403` body today; a future REST
/// ref-mutator's own `403` tomorrow).
#[derive(Debug, Clone)]
pub struct RefUpdateRejection {
    pub refname: String,
    pub pattern: String,
    pub fast_forward: bool,
    pub reason: RefUpdateRejectionReason,
}

#[derive(Debug)]
pub enum RefUpdateDecision {
    Allowed,
    Denied(RefUpdateRejection),
}

/// The branch-protection rejection matrix, verbatim from what used to be
/// `hooks::branch_protection_check`'s own inline handler body:
///
/// - No rules at all -- always allowed, no rule lookup wasted on the
///   common case.
/// - The matching rule (longest-pattern-wins, [`metadata::matching_rule`])
///   for each update, if any -- no match means this update is ungoverned.
/// - **Fast-forward detection**: a ref creation (`old` is all-zero) or a
///   no-op (`old == new`) is trivially a fast-forward; otherwise proven
///   via [`GitBackend::merge_base`](git::GitBackend::merge_base) —
///   `quarantine` (only ever meaningful for a real `pre-receive`
///   invocation, `None` for anything else) is what lets this see a real
///   push's own not-yet-permanent incoming objects.
/// - **The matrix itself**: a fast-forward needs `admin` only if
///   `block_direct_push` is set; anything else (force-push, deletion, or
///   two histories with no common ancestor) needs `admin` if *either*
///   `block_direct_push` or `block_force_push` is set.
/// - **The `admin`-holder override**: if the governing flag(s) require
///   `admin` and `pusher_subject` doesn't hold it on this repo, the
///   *whole* check returns the first rejection found — matching the
///   hook's own "reject the whole push on the first violation" behavior,
///   not a partial-apply.
/// - **`allowed_pushers`** (GitHub/Bitbucket-style "restrict who can
///   push"): a rule with a non-empty list governs *every* update it
///   matches, fast-forwards included, independent of
///   `block_direct_push`/`block_force_push` — being on the list (or
///   holding `admin`) is what a real "restrict pushes to specific
///   people/teams" protection means, not merely a stricter version of the
///   force-push check. Membership on the list is *also* accepted wherever
///   `block_direct_push`/`block_force_push` alone would otherwise demand
///   full `admin` — the doc on [`BranchProtection::allowed_pushers`]'s
///   equivalent, `CreateBranchProtectionRequest::allowed_pushers`, calls
///   this out explicitly: a listed subject may bypass those two flags
///   without needing `admin` itself.
pub async fn evaluate_ref_updates(
    state: &AppState,
    repo_id: RepoId,
    pusher_subject: &str,
    updates: &[RefUpdate],
    quarantine: Option<QuarantineObjectDirs>,
) -> common::Result<RefUpdateDecision> {
    let rules = state.branch_protection.list_rules(repo_id).await?;
    if rules.is_empty() {
        return Ok(RefUpdateDecision::Allowed);
    }

    for update in updates {
        let Some(rule) = metadata::matching_rule(&rules, &update.refname) else {
            continue;
        };

        let is_all_zero = |oid: &str| !oid.is_empty() && oid.chars().all(|c| c == '0');
        let is_creation = is_all_zero(&update.old);
        let is_fast_forward = if is_creation || update.old == update.new {
            true
        } else {
            match (Oid::new(update.old.clone()), Oid::new(update.new.clone())) {
                (Ok(old_oid), Ok(new_oid)) => {
                    match state.git_backend.merge_base(repo_id, old_oid.clone(), new_oid, quarantine.clone()).await {
                        Ok(base) => base == old_oid,
                        Err(_) => false,
                    }
                }
                _ => false,
            }
        };

        let requires_admin =
            if is_fast_forward { rule.block_direct_push } else { rule.block_direct_push || rule.block_force_push };
        let restricts_pushers = !rule.allowed_pushers.is_empty();
        if !requires_admin && !restricts_pushers {
            continue;
        }

        let claims = auth::Claims::from_subject(pusher_subject.to_string());
        let is_admin = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await.is_ok();
        if is_admin {
            continue;
        }

        if restricts_pushers && is_pusher_allowed(state, pusher_subject, &rule.allowed_pushers).await {
            continue;
        }

        return Ok(RefUpdateDecision::Denied(RefUpdateRejection {
            refname: update.refname.clone(),
            pattern: rule.pattern.clone(),
            fast_forward: is_fast_forward,
            reason: if restricts_pushers { RefUpdateRejectionReason::NotAnAllowedPusher } else { RefUpdateRejectionReason::PolicyRequiresAdmin },
        }));
    }

    Ok(RefUpdateDecision::Allowed)
}

/// Whether `pusher_subject` matches one of `allowed_pushers` -- either
/// directly (a bare identity subject, same shape `org_role_binding.
/// subject` uses for a person) or via `team:<keycloak_group_id>`
/// membership, resolved live against Keycloak (NF-26's own precedent: a
/// pull, not a frozen snapshot). A Keycloak lookup failure for one team
/// fails closed for *that* team's members only (logged, not propagated) —
/// the same per-team fail-closed posture `OrgRoleBindingAdapter::
/// load_policy` already established for the identical `team:` expansion
/// inside the authorization policy itself.
async fn is_pusher_allowed(state: &AppState, pusher_subject: &str, allowed_pushers: &[String]) -> bool {
    for allowed in allowed_pushers {
        if let Some(group_id) = allowed.strip_prefix("team:") {
            match state.keycloak.list_group_members(group_id).await {
                Ok(members) => {
                    if members.iter().any(|m| m.id == pusher_subject) {
                        return true;
                    }
                }
                Err(e) => {
                    tracing::error!(
                        error = %e, group_id = %group_id,
                        "failed to resolve a branch-protection allowed_pushers team while evaluating a push -- \
                         this team's members are temporarily withheld, not the whole check"
                    );
                }
            }
        } else if allowed == pusher_subject {
            return true;
        }
    }
    false
}
