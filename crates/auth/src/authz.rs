//! The Authorization Engine (P1-5, `P1-T3b`) — `ARCHITECTURE.md` §3.3's
//! "Authorization Engine (casbin-rs): RBAC + ABAC policy evaluation, walks
//! org hierarchy for inherited grants", living in this crate because §4.1
//! annotates it `auth (IdentityProvider, casbin)`.
//!
//! This closes the Phase-0 posture the phase's exit criteria call out by
//! name: until now *any* valid token could clone or push *any* repository,
//! and `POST /repos` / `POST /orgs` had no check at all.
//!
//! # How most-specific-wins is actually computed
//!
//! §4.4a: "a binding at a subgroup overrides one inherited from a parent
//! group." Rather than hand-rolling a walk, this uses **casbin's own
//! priority effector** (`e = priority(p_eft) || deny`), which stops at the
//! *first* policy line that matches and takes its effect verbatim. So the
//! entire resolution rule reduces to a single question: in what order are
//! the policy lines loaded?
//!
//! They are loaded **most-specific-first**, and that ordering is produced
//! in SQL by `metadata::RoleBindingRepository::list_policy_lines`
//! (`ORDER BY nlevel(org.path) DESC, ...`) — deepest org node first. The
//! consequence:
//!
//! - **inherit-allow** — nothing at the resource's own node, an `allow` at
//!   an ancestor: the ancestor's line is the first that matches, so it wins.
//! - **override-deny** — an ancestor allows, the resource's own node
//!   denies: the deeper `deny` is loaded first, matches first, wins.
//! - **override-allow** — an ancestor denies (or is silent), the resource's
//!   own node allows: the deeper `allow` is loaded first, wins.
//! - **most-specific-wins**, generally — in a 3+-level chain only the
//!   closest applicable binding is ever consulted, regardless of what sits
//!   above it, because the effector short-circuits on the first match.
//!
//! Deliberately **not** used: `OrganizationRepository::list_ancestors`.
//! Walking the chain node-by-node would mean one `enforce` call per level
//! plus a three-valued (allow/deny/no-opinion) merge written by hand — and
//! the materialized `ltree` path already *is* the ancestor chain, so an
//! ancestor test is a label-boundary prefix comparison
//! ([`org_scope_match`]), evaluated inside the matcher. One query, one
//! enforce call, and the resolution rule stays casbin's rather than ours.
//!
//! # Writing bindings that mean what you think they mean
//!
//! Two rules, both learned by writing a test that was wrong the first time
//! (see `tasks/phase-1-context.md`'s P1-5 entry):
//!
//! 1. **Authorization is closed by default**, so nothing needs an explicit
//!    `deny` merely to be withheld. A `deny` binding exists for exactly one
//!    job: overriding an allow *inherited from an ancestor*.
//! 2. **At one node, `deny` beats `allow`** when two bindings' roles have
//!    overlapping action sets — deterministic (it is an `ORDER BY`, not row
//!    insertion order) and fail-safe. The practical consequence: "read-only
//!    at this org" is `allow Reader` **alone**. Writing it as `allow Reader`
//!    + `deny Developer` at the same node takes `read` away too, because
//!    Developer's action set contains Reader's.
//!
//! # What is out of scope here (P1-6 owns it)
//!
//! The policy is reloaded from Postgres on **every decision**. That is
//! correct and simple, and deliberately slow: `ARCHITECTURE.md` §4.4a's two
//! cache layers (a warm compiled policy reloaded on `PolicyChanged`, plus a
//! per-decision TTL memo) are **P1-6**, a separate task. The seam for it is
//! exactly one line — [`CasbinAuthorizer::enforce`]'s `load_policy` call.

use crate::Claims;
use async_trait::async_trait;
use casbin::{CoreApi, DefaultModel, Enforcer};
use common::{Error, OrgId, RepoId, Result};
use metadata::{
    Effect, MetadataRepository, OrganizationRepository, PolicyLine, Role, RoleBindingRepository,
};
use std::sync::Arc;
use tokio::sync::Mutex;

/// What a caller wants to do. Every variant is driven by a real endpoint —
/// there are no reserved-for-later actions here, and no role in [`Role`]
/// whose action set is a duplicate of another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// `git clone`/`git fetch` (Smart HTTP upload-pack and both ref
    /// advertisements), and reading org metadata.
    Read,
    /// `git push` (Smart HTTP receive-pack).
    Write,
    /// Structural changes *inside* an org: creating a repository in it,
    /// creating a sub-org under it, moving or renaming it.
    Admin,
    /// Changing who may do any of the above — creating and deleting
    /// `ORG_ROLE_BINDING`s. Separate from [`Action::Admin`] because the
    /// power to grant power is the one that lets a principal escape its own
    /// role, so it is the single thing `Maintainer` does not get.
    Grant,
}

impl Action {
    pub fn as_str(&self) -> &'static str {
        match self {
            Action::Read => "read",
            Action::Write => "write",
            Action::Admin => "admin",
            Action::Grant => "grant",
        }
    }
}

/// The action set each stored [`Role`] grants — the platform's role ladder,
/// and the reason this mapping lives in `auth` rather than in `metadata`
/// (which stores the role but has no business deciding what it permits).
///
/// Every role is a strict superset of the one below it, and every role is
/// distinct: `Reader` ⊂ `Developer` ⊂ `Maintainer` ⊂ `Owner`.
pub fn actions_for(role: Role) -> &'static [Action] {
    match role {
        Role::Reader => &[Action::Read],
        Role::Developer => &[Action::Read, Action::Write],
        Role::Maintainer => &[Action::Read, Action::Write, Action::Admin],
        Role::Owner => &[Action::Read, Action::Write, Action::Admin, Action::Grant],
    }
}

/// What the caller wants to act on. Resolving a resource to its place in
/// the org tree is the authorizer's job, not the caller's — a handler that
/// had to look up the org path itself could look up the wrong one, and an
/// authorization API that is easy to hold wrong is a bug generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Repository(RepoId),
    Organization(OrgId),
}

/// Why a request was allowed. Denial is an `Err(Error::Forbidden)` rather
/// than a variant, so a caller that ignores the result cannot accidentally
/// treat a denial as success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A binding in the org tree allowed it.
    Allowed,
    /// The resource is **outside the org tree** (`org_id IS NULL`), so no
    /// policy exists to consult and Phase-0 behaviour is preserved: any
    /// authenticated identity may act.
    ///
    /// This is a deliberate, security-relevant default, not an oversight —
    /// see the [`Authorizer::enforce`] doc and `tasks/phase-1-context.md`'s
    /// P1-5 entry. It is a distinct variant precisely so that it is
    /// *visible*: callers log it, and a future strict mode flips it to a
    /// denial in exactly one place.
    AllowedUnscoped,
}

#[async_trait]
pub trait Authorizer: Send + Sync {
    /// `Ok(_)` if `claims` may perform `action` on `resource`;
    /// `Err(Error::Forbidden)` if not.
    ///
    /// **Org-less resources are allowed for any authenticated caller**
    /// ([`Decision::AllowedUnscoped`]). Every repository created before
    /// P1-4 has `org_id IS NULL` and there is no tree above it to carry a
    /// binding, so the alternatives were: deny them all (breaks every
    /// existing repository and every Phase-0/P1 regression fixture, for a
    /// blast radius this task's DoD does not ask for), or invent an
    /// implicit root org (a fabricated policy node no one granted anything
    /// at). Preserving today's behaviour for exactly the resources that
    /// already had it, while real enforcement applies the moment a resource
    /// has an `org_id`, is the honest middle — but it does mean an org-less
    /// repository stays as open as it is today until someone gives it an
    /// org.
    async fn enforce(&self, claims: &Claims, resource: Resource, action: Action) -> Result<Decision>;
}

/// The casbin model. `p_eft` + the priority effector is what makes
/// most-specific-wins fall out of the load order — see the module doc.
///
/// `orgScopeMatch` is registered by [`CasbinAuthorizer::new`]; casbin's
/// built-in matcher functions are all `keyMatch`/glob/regex shapes, and its
/// rhai engine is built with `Engine::new_raw()` (arithmetic, logic, array
/// and map packages only — **no string package**, so `starts_with` and even
/// string `+` are unavailable inside a matcher). Verified by reading
/// casbin 2.20's `enforcer.rs`, not assumed.
const MODEL: &str = "\
[request_definition]
r = sub, org, act

[policy_definition]
p = sub, org, act, eft

[policy_effect]
e = priority(p_eft) || deny

[matchers]
m = r.sub == p.sub && orgScopeMatch(r.org, p.org) && r.act == p.act
";

/// Does a binding at `policy_org` apply to a resource at `request_org`?
///
/// True when they are the same node, or when `policy_org` is an ancestor of
/// `request_org`. The `.` in the prefix test is what makes it
/// *label*-boundary safe: without it, a binding at `acme.plat` would
/// silently apply to `acme.platform`, which is a different org.
pub fn org_scope_match(request_org: &str, policy_org: &str) -> bool {
    request_org == policy_org
        || (request_org.len() > policy_org.len()
            && request_org.starts_with(policy_org)
            && request_org.as_bytes()[policy_org.len()] == b'.')
}

/// A casbin [`casbin::Adapter`] over `ORG_ROLE_BINDING`
/// (`ARCHITECTURE.md` §3.3's "Policy Store — Postgres-backed casbin
/// adapter"), reading through `metadata`'s trait rather than issuing SQL
/// itself — so this crate gains the intended `auth -> metadata` edge (§4.1)
/// and no second place in the codebase knows the table's shape.
///
/// **Read-only on purpose.** Every mutating `Adapter` method returns
/// `false`/`Ok` without touching Postgres: bindings are created and deleted
/// through `RoleBindingRepository` (which enforces the schema's uniqueness
/// and FK rules and returns a typed row), never by casbin writing back a
/// flattened, role-expanded policy line — round-tripping expanded lines
/// through `save_policy` would turn one binding into four rows and lose the
/// role entirely. `auto_save` is disabled at construction so casbin never
/// expects otherwise.
struct OrgRoleBindingAdapter {
    bindings: Arc<dyn RoleBindingRepository>,
}

/// Expands one stored binding into the casbin policy lines it represents:
/// one per action its role grants, carrying the binding's effect.
fn policy_lines_for(line: &PolicyLine) -> Vec<Vec<String>> {
    let eft = match line.effect {
        Effect::Allow => "allow",
        Effect::Deny => "deny",
    };
    actions_for(line.role)
        .iter()
        .map(|action| {
            vec![line.subject.clone(), line.org_path.clone(), action.as_str().to_string(), eft.to_string()]
        })
        .collect()
}

#[async_trait]
impl casbin::Adapter for OrgRoleBindingAdapter {
    async fn load_policy(&mut self, m: &mut dyn casbin::Model) -> casbin::Result<()> {
        let lines = self
            .bindings
            .list_policy_lines()
            .await
            .map_err(|e| casbin::error::AdapterError(Box::new(std::io::Error::other(e.to_string()))))?;

        // Insertion order *is* the resolution order (casbin stores policies
        // in a `LinkedHashSet`, and the priority effector stops at the
        // first match) — so this must preserve `list_policy_lines`'s
        // most-specific-first ordering exactly, and must not sort,
        // deduplicate, or parallelise.
        let Some(section) = m.get_mut_model().get_mut("p") else {
            return Ok(());
        };
        let Some(assertion) = section.get_mut("p") else {
            return Ok(());
        };
        for line in &lines {
            for rule in policy_lines_for(line) {
                assertion.get_mut_policy().insert(rule);
            }
        }
        Ok(())
    }

    async fn load_filtered_policy<'a>(
        &mut self,
        m: &mut dyn casbin::Model,
        _f: casbin::Filter<'a>,
    ) -> casbin::Result<()> {
        // Nothing filters this policy today; loading everything is the
        // correct (if unfiltered) answer, and `is_filtered()` reports false
        // so casbin never believes it has a partial view.
        self.load_policy(m).await
    }

    async fn save_policy(&mut self, _m: &mut dyn casbin::Model) -> casbin::Result<()> {
        Ok(())
    }
    async fn clear_policy(&mut self) -> casbin::Result<()> {
        Ok(())
    }
    fn is_filtered(&self) -> bool {
        false
    }
    async fn add_policy(&mut self, _: &str, _: &str, _: Vec<String>) -> casbin::Result<bool> {
        Ok(false)
    }
    async fn add_policies(&mut self, _: &str, _: &str, _: Vec<Vec<String>>) -> casbin::Result<bool> {
        Ok(false)
    }
    async fn remove_policy(&mut self, _: &str, _: &str, _: Vec<String>) -> casbin::Result<bool> {
        Ok(false)
    }
    async fn remove_policies(&mut self, _: &str, _: &str, _: Vec<Vec<String>>) -> casbin::Result<bool> {
        Ok(false)
    }
    async fn remove_filtered_policy(
        &mut self,
        _: &str,
        _: &str,
        _: usize,
        _: Vec<String>,
    ) -> casbin::Result<bool> {
        Ok(false)
    }
}

/// The real [`Authorizer`]: a casbin enforcer over `ORG_ROLE_BINDING`.
pub struct CasbinAuthorizer {
    /// `Mutex`, not `RwLock`, because every decision currently reloads the
    /// policy (`&mut` on the enforcer). When P1-6 makes reloads
    /// event-driven this becomes a read-mostly lock; until then a read lock
    /// would be a lie about what happens under it.
    enforcer: Mutex<Enforcer>,
    metadata: Arc<dyn MetadataRepository>,
    organizations: Arc<dyn OrganizationRepository>,
}

impl CasbinAuthorizer {
    pub async fn new(
        bindings: Arc<dyn RoleBindingRepository>,
        metadata: Arc<dyn MetadataRepository>,
        organizations: Arc<dyn OrganizationRepository>,
    ) -> Result<Self> {
        let model = DefaultModel::from_str(MODEL)
            .await
            .map_err(|e| Error::Other(format!("failed to parse the casbin model: {e}")))?;
        let adapter = OrgRoleBindingAdapter { bindings };
        let mut enforcer = Enforcer::new(model, adapter)
            .await
            .map_err(|e| Error::Other(format!("failed to build the casbin enforcer: {e}")))?;

        // The matcher's ancestor test. Registered after construction
        // because rhai resolves function calls at eval time, not when the
        // matcher AST is compiled (which happens inside `Enforcer::new`).
        enforcer.add_function(
            "orgScopeMatch",
            casbin::function_map::OperatorFunction::Arg2(|request_org, policy_org| {
                org_scope_match(&request_org.into_string().unwrap_or_default(), &policy_org.into_string().unwrap_or_default())
                    .into()
            }),
        );
        // See `OrgRoleBindingAdapter`'s doc: casbin must never write back.
        enforcer.enable_auto_save(false);

        Ok(Self { enforcer: Mutex::new(enforcer), metadata, organizations })
    }

    /// Where in the org tree this resource sits: `None` means "outside the
    /// tree entirely" (see [`Decision::AllowedUnscoped`]).
    async fn org_path_of(&self, resource: Resource) -> Result<Option<String>> {
        match resource {
            Resource::Organization(id) => Ok(Some(self.organizations.get_organization(id).await?.path)),
            Resource::Repository(id) => {
                let repository = self.metadata.get_repository(id).await?;
                match repository.org_id {
                    None => Ok(None),
                    Some(org_id) => Ok(Some(self.organizations.get_organization(OrgId::new(org_id)).await?.path)),
                }
            }
        }
    }
}

#[async_trait]
impl Authorizer for CasbinAuthorizer {
    async fn enforce(&self, claims: &Claims, resource: Resource, action: Action) -> Result<Decision> {
        let Some(org_path) = self.org_path_of(resource).await? else {
            tracing::debug!(
                subject = %claims.subject,
                action = action.as_str(),
                "authorization skipped: resource is outside the org tree (P1-5 unscoped default)"
            );
            return Ok(Decision::AllowedUnscoped);
        };

        let mut enforcer = self.enforcer.lock().await;
        // P1-6's seam — see the module doc. Until the `PolicyChanged`
        // invalidation exists, a freshly created binding has to take effect
        // on the very next request, so the policy is re-read every time.
        enforcer
            .load_policy()
            .await
            .map_err(|e| Error::Other(format!("failed to load the authorization policy: {e}")))?;

        let allowed = enforcer
            .enforce((claims.subject.as_str(), org_path.as_str(), action.as_str()))
            .map_err(|e| Error::Other(format!("authorization check failed: {e}")))?;
        drop(enforcer);

        if allowed {
            Ok(Decision::Allowed)
        } else {
            // The message is for our logs; handlers must not echo it back.
            Err(Error::Forbidden(format!(
                "subject {} may not {} at org {org_path}",
                claims.subject,
                action.as_str()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn org_scope_match_is_label_boundary_safe() {
        assert!(org_scope_match("acme", "acme"), "a node is in its own scope");
        assert!(org_scope_match("acme.platform", "acme"), "a child is in its ancestor's scope");
        assert!(org_scope_match("acme.platform.backend", "acme"), "so is a grandchild");
        assert!(!org_scope_match("acme", "acme.platform"), "an ancestor is NOT in its descendant's scope");
        // The bug the trailing `.` exists to prevent: `acme.plat` is a
        // different org from `acme.platform`, and a plain `starts_with`
        // would leak a grant from one to the other.
        assert!(!org_scope_match("acme.platform", "acme.plat"));
        assert!(!org_scope_match("acmex", "acme"));
        assert!(!org_scope_match("widgets.platform", "acme"));
    }

    #[test]
    fn the_role_ladder_is_strictly_increasing_and_has_no_duplicates() {
        let ladder = [Role::Reader, Role::Developer, Role::Maintainer, Role::Owner];
        for pair in ladder.windows(2) {
            let (lower, higher) = (actions_for(pair[0]), actions_for(pair[1]));
            assert!(
                lower.iter().all(|a| higher.contains(a)),
                "{:?} should grant everything {:?} does",
                pair[1],
                pair[0]
            );
            assert!(higher.len() > lower.len(), "{:?} must grant strictly more than {:?}", pair[1], pair[0]);
        }
    }

    #[test]
    fn a_binding_expands_to_one_policy_line_per_action_its_role_grants() {
        let line = PolicyLine {
            subject: "alice".to_string(),
            org_path: "acme.platform".to_string(),
            role: Role::Developer,
            effect: Effect::Deny,
        };
        assert_eq!(
            policy_lines_for(&line),
            vec![
                vec!["alice".to_string(), "acme.platform".to_string(), "read".to_string(), "deny".to_string()],
                vec!["alice".to_string(), "acme.platform".to_string(), "write".to_string(), "deny".to_string()],
            ]
        );
    }
}
