//! The branch-protection rejection matrix (NF-14) — moved here from
//! `apps/server::branch_protection` so `crates/agentgw`'s own MCP
//! `delete_branch` tool can enforce the exact same rule a real `git push
//! --delete` and the REST `DELETE /repos/{id}/branches/{name}` route
//! already do, rather than a second hand-written copy that could silently
//! drift from it. `apps/server::branch_protection::evaluate_ref_updates`
//! is now a thin `&AppState`-shaped wrapper over [`evaluate_ref_updates`]
//! below, kept so every existing REST call site (`branches.rs`,
//! `hooks.rs`'s own real `pre-receive` handler, `architecture_edit.rs`,
//! `releases.rs`) needed zero changes.
//!
//! Takes each dependency as an explicit reference rather than a whole
//! `AppState` (an `apps/server`-only type this crate cannot see) — the
//! same "narrow explicit params over an app-specific state bag" shape
//! `crates/metadata::mr_review::required_approvals_satisfied` already
//! uses for the identical REST/MCP-shared reason.

use crate::authz::{Action, Authorizer, Resource};
use crate::keycloak_admin::KeycloakAdminClient;
use crate::Claims;
use common::{Oid, RepoId};
use git::GitBackend;
use metadata::BranchProtectionRepository;

/// One `<old> <new> <ref>` update — the same three fields a real
/// `pre-receive` push reports on its own stdin, one line per updated
/// ref. Generalized so any REST or MCP ref-mutator (a branch create,
/// delete, or a real push) can describe its own update(s) in the
/// identical shape and run them through the identical policy in
/// [`evaluate_ref_updates`].
#[derive(Debug, Clone)]
pub struct RefUpdate {
    pub old: String,
    pub new: String,
    pub refname: String,
}

/// Why [`evaluate_ref_updates`] denied an update — lets a caller phrase a
/// more specific error than one generic "admin required" message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefUpdateRejectionReason {
    /// `block_direct_push`/`block_force_push` governs this update, the
    /// rule has no `allowed_pushers` list (or none of the update's
    /// history matters — see [`evaluate_ref_updates`]'s own doc), and
    /// `pusher_subject` doesn't hold `admin`.
    PolicyRequiresAdmin,
    /// The rule's `allowed_pushers` is non-empty, and `pusher_subject` is
    /// neither an `admin`-holder nor named in it (directly, or via
    /// `team:` membership).
    NotAnAllowedPusher,
}

/// A rejected update — carries exactly what a caller needs to build its
/// own error response (a `pre-receive` hook's `403` body, a REST route's
/// `403`, or an MCP tool's `invalid_request`).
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
/// `apps/server::hooks::branch_protection_check`'s own inline handler
/// body, then `apps/server::branch_protection::evaluate_ref_updates`:
///
/// - No rules at all — always allowed, no rule lookup wasted on the
///   common case.
/// - The matching rule (longest-pattern-wins, [`metadata::matching_rule`])
///   for each update, if any — no match means this update is ungoverned.
/// - **Fast-forward detection**: a ref creation (`old` is all-zero) or a
///   no-op (`old == new`) is trivially a fast-forward; otherwise proven
///   via [`GitBackend::merge_base`] — `quarantine` (only ever meaningful
///   for a real `pre-receive` invocation, `None` for anything else) is
///   what lets this see a real push's own not-yet-permanent incoming
///   objects.
/// - **The matrix itself**: a fast-forward needs `admin` only if
///   `block_direct_push` is set; anything else (force-push, deletion, or
///   two histories with no common ancestor) needs `admin` if *either*
///   `block_direct_push` or `block_force_push` is set.
/// - **The `admin`-holder override**: if the governing flag(s) require
///   `admin` and `pusher_subject` doesn't hold it on this repo, the
///   *whole* check returns the first rejection found — matching a real
///   push's own "reject the whole push on the first violation" behavior,
///   not a partial-apply.
/// - **`allowed_pushers`** (GitHub/Bitbucket-style "restrict who can
///   push"): a rule with a non-empty list governs *every* update it
///   matches, fast-forwards included, independent of
///   `block_direct_push`/`block_force_push` — being on the list (or
///   holding `admin`) is what a real "restrict pushes to specific
///   people/teams" protection means, not merely a stricter version of the
///   force-push check. Membership on the list is *also* accepted wherever
///   `block_direct_push`/`block_force_push` alone would otherwise demand
///   full `admin`.
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_ref_updates(
    branch_protection: &dyn BranchProtectionRepository,
    git_backend: &dyn GitBackend,
    authorizer: &dyn Authorizer,
    keycloak: &KeycloakAdminClient,
    repo_id: RepoId,
    pusher_subject: &str,
    updates: &[RefUpdate],
    quarantine: Option<git::QuarantineObjectDirs>,
) -> common::Result<RefUpdateDecision> {
    // `list_effective_rules`, not `list_rules`: also honors any org-level
    // default this repo inherits. See that method's own doc for the one
    // real, named gap this introduces — the offline fail-closed marker
    // file (`apps/server::hooks`'s own concern) only ever reflects this
    // repo's own explicit rules, never an inherited default.
    let rules = branch_protection.list_effective_rules(repo_id).await?;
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
                (Ok(old_oid), Ok(new_oid)) => match git_backend.merge_base(repo_id, old_oid.clone(), new_oid, quarantine.clone()).await {
                    Ok(base) => base == old_oid,
                    Err(_) => false,
                },
                _ => false,
            }
        };

        let requires_admin = if is_fast_forward { rule.block_direct_push } else { rule.block_direct_push || rule.block_force_push };
        let restricts_pushers = !rule.allowed_pushers.is_empty();
        if !requires_admin && !restricts_pushers {
            continue;
        }

        let claims = Claims::from_subject(pusher_subject.to_string());
        let is_admin = authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await.is_ok();
        if is_admin {
            continue;
        }

        if restricts_pushers && is_pusher_allowed(keycloak, pusher_subject, &rule.allowed_pushers).await {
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

/// Whether `pusher_subject` matches one of `allowed_pushers` — either
/// directly (a bare identity subject, same shape `org_role_binding.
/// subject` uses for a person) or via `team:<keycloak_group_id>`
/// membership, resolved live against Keycloak (a pull, not a frozen
/// snapshot). A Keycloak lookup failure for one team fails closed for
/// *that* team's members only (logged, not propagated) — the same
/// per-team fail-closed posture `OrgRoleBindingAdapter::load_policy`
/// already establishes for the identical `team:` expansion inside the
/// authorization policy itself.
async fn is_pusher_allowed(keycloak: &KeycloakAdminClient, pusher_subject: &str, allowed_pushers: &[String]) -> bool {
    for allowed in allowed_pushers {
        if let Some(group_id) = allowed.strip_prefix("team:") {
            match keycloak.list_group_members(group_id).await {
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
