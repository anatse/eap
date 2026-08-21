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
//!    plus `deny Developer` at the same node takes `read` away too, because
//!    Developer's action set contains Reader's.
//!
//! # P1-6 — the two cache layers, and how `invalidate` replaced the
//! per-decision `load_policy` call
//!
//! P1-5 reloaded the whole policy from Postgres on *every* decision —
//! correct, simple, and deliberately slow, with the seam named explicitly:
//! "the seam for [caching] is exactly one line — `enforce`'s `load_policy`
//! call." P1-6 is that line, replaced by two layers (`ARCHITECTURE.md`
//! §4.4a):
//!
//! 1. **The compiled policy model** — the casbin `Enforcer` itself, now
//!    reloaded only by [`CasbinAuthorizer::invalidate`], never by
//!    `enforce`. Behind a `tokio::sync::RwLock` rather than a `Mutex`: most
//!    calls only read it (`Enforcer::enforce` takes `&self`), and only
//!    `invalidate` needs `&mut` (`Enforcer::load_policy`) — a `Mutex` here
//!    would serialize concurrent decisions for no reason once reloads stop
//!    happening on every one of them.
//! 2. **A per-`(subject, org_path, action)` TTL memo** — deliberately
//!    keyed on the *resolved org path*, not the resource id: two different
//!    repositories in the same org, same subject, same action always
//!    resolve to the same verdict (nothing about a specific repository ever
//!    enters the matcher), so keying on the resource would only fragment
//!    the cache. This is also exactly the granularity
//!    [`org_scope_match`]-based invalidation needs — see `invalidate`'s doc.
//!
//! **What still triggers a reload:** `invalidate(org_path)` — called
//! synchronously by whatever process just wrote a binding (so *this*
//! node's very next decision is correct, matching P1-5's tests for that
//! property, which still pass unchanged), and by a background consumer of
//! the `PolicyChanged` Kafka topic (`apps/server/src/policy_relay.rs`), so
//! every *other* node picks it up within one bus hop — the DoD's exact
//! phrase, and now a real, tested property rather than an aspiration.

use crate::Claims;
use async_trait::async_trait;
use casbin::{CoreApi, DefaultModel, Enforcer};
use common::{Error, OrgId, RepoId, Result};
use metadata::{
    Effect, MetadataRepository, OrganizationRepository, PolicyLine, RepoVisibility, Role, RoleBindingRepository,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};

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

    /// NF-8 (`tasks/new_features_plan.md`): parses the value a caller
    /// might legitimately name over an untrusted boundary (a REST query
    /// param, e.g. `GET /orgs?action=admin` — see `orgs::list_orgs`),
    /// the inverse of [`Self::as_str`]. `None` on anything else, left
    /// for the caller to turn into a real 400, not a silent fallback to
    /// some default action.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Action::Read),
            "write" => Some(Action::Write),
            "admin" => Some(Action::Admin),
            "grant" => Some(Action::Grant),
            _ => None,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// ([`Decision::AllowedUnscoped`]) **unless strict mode is on** (NF-12,
    /// [`set_strict_org_scoping`](Self::set_strict_org_scoping)). Every
    /// repository created before P1-4 has `org_id IS NULL` and there is no
    /// tree above it to carry a binding, so the alternatives were: deny
    /// them all outright (breaks every existing repository and every
    /// Phase-0/P1 regression fixture for a blast radius that task's DoD
    /// never asked for), or invent an implicit root org (a fabricated
    /// policy node no one granted anything at). Preserving today's
    /// behaviour by default, with a real flag to close it once operators
    /// are ready, is the honest middle.
    async fn enforce(&self, claims: &Claims, resource: Resource, action: Action) -> Result<Decision>;

    /// Reloads the policy from Postgres and drops every cached decision at
    /// or below `org_path` (P1-6) — the whole point being that a binding
    /// change is visible on the very next [`enforce`](Self::enforce) call,
    /// not after some TTL or restart. Called synchronously by whatever
    /// process just wrote the binding, and by every other node's
    /// `PolicyChanged` consumer — see the module doc.
    ///
    /// `org_path` scopes the *cache invalidation*, not the policy reload:
    /// casbin has no partial `load_policy`, so the compiled model is always
    /// reloaded in full; only the per-decision memo can be — and is —
    /// narrowed to the affected subtree.
    async fn invalidate(&self, org_path: &str) -> Result<()>;

    /// NF-12: flips whether an org-less resource's [`enforce`](Self::enforce)
    /// returns [`Decision::AllowedUnscoped`] (off, the default every
    /// constructor starts with — unchanged Phase-0 behaviour, so the
    /// existing regression suite is unaffected unless a test opts in) or
    /// `Err(Error::Forbidden)` (on). A trait method, not a `CasbinAuthorizer`-
    /// only one, so the one real production call site (`apps/server::main`)
    /// can flip it through the `Arc<dyn Authorizer>` `AppState.authorizer`
    /// already holds, matching this project's established "narrow, explicit
    /// override after construction" shape for every other config-driven
    /// `AppState` field (`git_clone_base_url`, `region_role`, ...) —
    /// `build_state` itself deliberately takes no `AppConfig` (see its own
    /// doc), so the real entry point applies this the same way it applies
    /// those.
    fn set_strict_org_scoping(&self, strict: bool);

    /// The complement read of [`set_strict_org_scoping`](Self::set_strict_org_scoping)
    /// -- added for `repos::create_repo`'s own NF-12 follow-up fix: under
    /// strict mode, creating a *new* org-less repository must be refused
    /// outright rather than silently succeeding into a resource
    /// `enforce` will then deny everyone, including its own creator,
    /// from ever reading or writing again (found live: `POST /repos`
    /// with no `org_id` under strict mode produced exactly that
    /// permanently orphaned row).
    fn is_strict_org_scoping(&self) -> bool;

    /// NF-26: wires a real `KeycloakAdminClient` in for team-binding
    /// (`team:<group_id>` subject) expansion at policy-load time — a trait
    /// method for the identical reason `set_strict_org_scoping` is one:
    /// the one real production call site reaches it through `Arc<dyn
    /// Authorizer>`. Optional by omission, not by an `Option` parameter —
    /// a team binding with no client ever configured just resolves to
    /// zero members (logged, not an error); most `CasbinAuthorizer`
    /// construction call sites (test fixtures with no team-binding
    /// scenario) never need to call this at all.
    async fn set_keycloak_admin_client(&self, client: Arc<crate::keycloak_admin::KeycloakAdminClient>);

    /// NF-36: the anonymous-principal half of [`enforce`](Self::enforce),
    /// deliberately a *separate* method rather than a signature change to
    /// `enforce` itself. `enforce` has 35+ real call sites, every one of
    /// them already holding a genuine, authenticated `Claims` it will
    /// always have — threading an `Option<&Claims>` through all of them
    /// for the sake of the handful that ever need to tolerate a missing
    /// one would be exactly the "twenty new checks" `new_features.md`'s
    /// own framing warns against; one new method, called only from the
    /// few routes that actually gained an anonymous entry point
    /// (`apps/server::authn::authenticate_or_anonymous`'s own doc names
    /// them), is the real minimal-diff shape.
    ///
    /// An anonymous caller can only ever gain `Read` on a
    /// [`Resource::Repository`] whose `visibility` is
    /// [`RepoVisibility::Public`] — never `Write`/`Admin`/`Grant` (`Err`
    /// immediately, no lookup needed), never a [`Resource::Organization`]
    /// (no "public org" concept exists), and never an org-less repository
    /// (`repo_visibility` is only ever `Some` for a repo with an `org_id`
    /// — see [`ResourceFacts`]'s own doc — so an org-less repository
    /// resolves to `None` here and is denied; unlike [`enforce`](Self::enforce)'s
    /// authenticated-caller [`Decision::AllowedUnscoped`] default, an
    /// *unauthenticated* caller getting silently org-less-unscoped access
    /// would be a real, serious hole, not a preserved Phase-0 behaviour).
    /// Never memoized, never consulted by casbin at all — this is a pure
    /// visibility check, the exact same one `enforce`'s own NF-9/NF-36
    /// branch already makes for an authenticated caller, just without a
    /// `Claims` to fall through to a policy decision for.
    async fn enforce_anonymous(&self, resource: Resource, action: Action) -> Result<Decision>;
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
    /// NF-26: resolves `team:<group_id>` subjects' current membership at
    /// load time — see [`load_policy`](casbin::Adapter::load_policy)'s own
    /// doc on this impl for the expansion this powers.
    ///
    /// A *settable* cell, not a constructor parameter — `CasbinAuthorizer::
    /// new`/`with_memo_ttl` have 40+ real call sites across `apps/server`
    /// (mostly test fixtures, per that crate's own `build_state` doc:
    /// "each parameter is an independent construction input with dozens of
    /// call sites already threading it through positionally"), and every
    /// one of them constructs the same shared, mostly-unused-by-them
    /// dependency identically — adding it as a 4th required constructor
    /// argument would mean editing all of them for a capability most never
    /// exercise. `set_keycloak_admin_client` (mirroring `set_strict_org_
    /// scoping`'s own identical "core deps at construction, an optional
    /// capability wired in after" shape) is the one real production call
    /// site's job; a team binding with no client ever configured simply
    /// resolves to zero members (fails closed, logged), same as any other
    /// per-team expansion failure this adapter already tolerates.
    keycloak: Arc<Mutex<Option<Arc<crate::keycloak_admin::KeycloakAdminClient>>>>,
}

/// The stable prefix a `team:<group_id>` subject carries in
/// `org_role_binding.subject` — NF-26's own resolved "stable join key"
/// fork: the Keycloak *group id* (a UUID, survives a rename), never the
/// group's display name/path.
const TEAM_SUBJECT_PREFIX: &str = "team:";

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
            // NF-26's own resolved fork: **expansion, not casbin groups**
            // (`[role_definition] g = _, _`). A `team:<group_id>` subject
            // is expanded here, at load time, into one real policy line
            // per the group's *current* Keycloak member — the matcher
            // (`m = r.sub == p.sub && ...`) never needs to know teams
            // exist at all, so this needed zero changes to `MODEL`, the
            // memo key, or any of the 34+ `.enforce(` call sites the
            // 4th-dimension alternative would have broken.
            //
            // **Pull, not push**: membership is resolved fresh on every
            // `load_policy()` call, which only re-runs on
            // `Authorizer::invalidate` (a real write to *some* binding
            // triggers it) — there is no separate poller watching
            // Keycloak for membership changes. A named, accepted
            // staleness bound: a team's membership can drift from
            // Keycloak's own state until the next write anywhere in the
            // affected subtree, not a live subscription. Building a real
            // push listener (Keycloak's own admin-events webhook) is
            // real, separate infrastructure this task's own DoD doesn't
            // ask for.
            //
            // **Fails closed per-team, not for the whole reload**: a
            // Keycloak outage (or a group deleted after a binding
            // referenced it) must not take every *unrelated* binding down
            // with it — logged and skipped, contributing zero policy
            // lines for that one team, rather than propagating an error
            // out of `load_policy` and failing every decision platform-
            // wide.
            if let Some(group_id) = line.subject.strip_prefix(TEAM_SUBJECT_PREFIX) {
                let keycloak = self.keycloak.lock().await.clone();
                match keycloak {
                    Some(client) => match client.list_group_members(group_id).await {
                        Ok(members) => {
                            for member in members {
                                let expanded = PolicyLine {
                                    subject: member.id,
                                    org_path: line.org_path.clone(),
                                    role: line.role,
                                    effect: line.effect,
                                };
                                for rule in policy_lines_for(&expanded) {
                                    assertion.get_mut_policy().insert(rule);
                                }
                            }
                        }
                        Err(e) => {
                            tracing::error!(
                                error = %e, group_id = %group_id, org_path = %line.org_path,
                                "failed to resolve a team binding's Keycloak membership while loading policy -- \
                                 this team's grant is temporarily withheld, not the whole policy reload"
                            );
                        }
                    },
                    None => {
                        tracing::warn!(
                            group_id = %group_id, org_path = %line.org_path,
                            "a team-scoped binding exists but no KeycloakAdminClient is configured on this authorizer -- \
                             this team's grant is withheld"
                        );
                    }
                }
            } else {
                for rule in policy_lines_for(line) {
                    assertion.get_mut_policy().insert(rule);
                }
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

/// One decision the memo has already computed — an `Allowed`/`Denied` pair
/// rather than a `Result`, since a cached denial has to reconstruct the
/// same `Error::Forbidden` a fresh miss would produce, not just "no."
#[derive(Debug, Clone)]
enum CachedOutcome {
    Allowed,
    Denied(String),
}

struct MemoEntry {
    outcome: CachedOutcome,
    inserted_at: Instant,
}

/// Default TTL for the per-decision memo (§4.4a: "memoized with a short
/// TTL"). Not load-bearing for correctness — [`CasbinAuthorizer::invalidate`]
/// is what bounds staleness after a real change — this only bounds how long
/// an *unchanged* answer is repeated without re-asking casbin. 30s is
/// arbitrary but not blind: short enough that a process that somehow missed
/// its own invalidation (a bug, not the designed path) self-heals well
/// inside a human's patience, long enough that a hot path (a CI job
/// re-checking the same repo hundreds of times) gets real benefit.
const DEFAULT_MEMO_TTL: Duration = Duration::from_secs(30);

/// How long a successful `org_path_of` lookup goes unrefreshed before the
/// next call tries Postgres again (cross-architecture review Finding 3,
/// 2026-07-29) — see [`StaleWhileErrorCache`]'s doc for why this bounds
/// freshness, not the fallback-on-error behavior that's the actual point.
const ORG_PATH_CACHE_TTL: Duration = Duration::from_secs(60);

/// The real [`Authorizer`]: a casbin enforcer over `ORG_ROLE_BINDING`, plus
/// P1-6's two cache layers — see the module doc for the shape and why.
pub struct CasbinAuthorizer {
    enforcer: RwLock<Enforcer>,
    metadata: Arc<dyn MetadataRepository>,
    organizations: Arc<dyn OrganizationRepository>,
    memo: Mutex<HashMap<(String, String, &'static str), MemoEntry>>,
    memo_ttl: Duration,
    /// Exposed only as `cache_stats()`, an inherent method — introspection
    /// for the DoD's "cache-hit baselines," not a real authorization
    /// capability, so it stays off the [`Authorizer`] trait.
    memo_hits: AtomicUsize,
    memo_misses: AtomicUsize,
    /// Finding 3: `resource -> org path` survives a Postgres outage by
    /// falling back to the last known answer instead of hanging/erroring.
    /// A *different* cache from `memo` above — that one is about decision
    /// freshness (security-sensitive, short TTL, invalidated on every
    /// binding write); this one is about availability of a structurally
    /// stable fact. Both get purged together in [`Self::invalidate`],
    /// since a move/rename is the one write that changes this cache's
    /// answer.
    org_path_cache: common::StaleWhileErrorCache<Resource, ResourceFacts>,
    /// NF-12: `false` (Phase-0 behaviour, unaffected) until
    /// [`Authorizer::set_strict_org_scoping`] flips it — see that method's
    /// own doc for why every constructor starts here rather than reading a
    /// default from somewhere. `AtomicBool` rather than plain `bool` since
    /// `enforce`/`invalidate` only ever take `&self` (this project's own
    /// "no `Mutex` where an atomic suffices" precedent, matching
    /// `memo_hits`/`memo_misses` immediately above).
    strict_org_scoping: AtomicBool,
    /// NF-26: the same cell `OrgRoleBindingAdapter::keycloak` reads —
    /// `set_keycloak_admin_client` is the only writer.
    keycloak: Arc<Mutex<Option<Arc<crate::keycloak_admin::KeycloakAdminClient>>>>,
}

/// What [`CasbinAuthorizer::resource_facts_of`] resolves a [`Resource`] to
/// — widened from a bare `org_path: Option<String>` by NF-9/NF-9b so a
/// repository's visibility and archive state ride along in the *same*
/// already-cached lookup, at zero extra queries (`get_repository` was
/// already fetching the full row and discarding everything but `org_id`).
///
/// `repo_visibility`/`repo_archived` are only ever `Some`/`true` for a
/// [`Resource::Repository`] that has an `org_id` — an org resource or an
/// org-less repository carry no visibility/archive concept of their own
/// (the latter is already maximally open via [`Decision::AllowedUnscoped`],
/// so neither field could change anything for it).
#[derive(Debug, Clone, Default)]
struct ResourceFacts {
    org_path: Option<String>,
    repo_visibility: Option<RepoVisibility>,
    repo_archived: bool,
}

impl CasbinAuthorizer {
    pub async fn new(
        bindings: Arc<dyn RoleBindingRepository>,
        metadata: Arc<dyn MetadataRepository>,
        organizations: Arc<dyn OrganizationRepository>,
    ) -> Result<Self> {
        Self::with_memo_ttl(bindings, metadata, organizations, DEFAULT_MEMO_TTL).await
    }

    /// Exists so tests can use a short TTL instead of waiting out the
    /// production default — the same pattern as
    /// `KeycloakJwtVerifier::fetch_with_tuning` (P1-2).
    pub async fn with_memo_ttl(
        bindings: Arc<dyn RoleBindingRepository>,
        metadata: Arc<dyn MetadataRepository>,
        organizations: Arc<dyn OrganizationRepository>,
        memo_ttl: Duration,
    ) -> Result<Self> {
        let model = DefaultModel::from_str(MODEL)
            .await
            .map_err(|e| Error::Other(format!("failed to parse the casbin model: {e}")))?;
        let keycloak_cell = Arc::new(Mutex::new(None));
        let adapter = OrgRoleBindingAdapter { bindings, keycloak: keycloak_cell.clone() };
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

        Ok(Self {
            enforcer: RwLock::new(enforcer),
            metadata,
            organizations,
            memo: Mutex::new(HashMap::new()),
            memo_ttl,
            memo_hits: AtomicUsize::new(0),
            memo_misses: AtomicUsize::new(0),
            org_path_cache: common::StaleWhileErrorCache::new(ORG_PATH_CACHE_TTL),
            strict_org_scoping: AtomicBool::new(false),
            keycloak: keycloak_cell,
        })
    }

    /// Where in the org tree this resource sits, plus (NF-9/NF-9b) a
    /// repository's visibility and archive state, all from the *same*
    /// cached lookup — see [`ResourceFacts`]'s doc. `org_path: None` means
    /// "outside the tree entirely" (see [`Decision::AllowedUnscoped`]).
    async fn resource_facts_of(&self, resource: Resource) -> Result<ResourceFacts> {
        self.org_path_cache
            .get_or_refresh(resource, || async move {
                match resource {
                    Resource::Organization(id) => {
                        Ok(ResourceFacts { org_path: Some(self.organizations.get_organization(id).await?.path), ..Default::default() })
                    }
                    Resource::Repository(id) => {
                        let repository = self.metadata.get_repository(id).await?;
                        match repository.org_id {
                            None => Ok(ResourceFacts::default()),
                            Some(org_id) => {
                                // NF-25: a repo-scoped binding attaches to
                                // this repo's own synthetic node
                                // (`organization.repo_id`), one level
                                // deeper than its real org -- if one
                                // exists, *that* is the path casbin must
                                // evaluate the request against, not the
                                // org's own (an org-level binding still
                                // matches it, via `org_scope_match`'s
                                // ancestor-prefix test, exactly as before).
                                // Falls back to the org's own path,
                                // preserving today's `NotFound` on a
                                // dangling `org_id` — a query that
                                // silently COALESCEd to `None` instead
                                // would turn a genuinely inconsistent
                                // reference into a quiet `AllowedUnscoped`,
                                // not an error.
                                let org_path = match self.organizations.find_repo_node(id).await? {
                                    Some(node) => node.path,
                                    None => self.organizations.get_organization(OrgId::new(org_id)).await?.path,
                                };
                                Ok(ResourceFacts {
                                    org_path: Some(org_path),
                                    repo_visibility: Some(repository.visibility),
                                    repo_archived: repository.archived_at.is_some(),
                                })
                            }
                        }
                    }
                }
            })
            .await
    }

    /// `(hits, misses)` on the per-decision memo since construction — the
    /// raw counters behind the DoD's "cache-hit baselines in context log."
    /// Not reset by `invalidate`: a burst of misses right after a real
    /// policy change is expected and informative, not noise to hide.
    pub fn cache_stats(&self) -> (usize, usize) {
        (self.memo_hits.load(Ordering::Relaxed), self.memo_misses.load(Ordering::Relaxed))
    }

    fn outcome_to_decision(outcome: &CachedOutcome) -> Result<Decision> {
        match outcome {
            CachedOutcome::Allowed => Ok(Decision::Allowed),
            CachedOutcome::Denied(detail) => Err(Error::Forbidden(detail.clone())),
        }
    }
}

#[async_trait]
impl Authorizer for CasbinAuthorizer {
    async fn enforce(&self, claims: &Claims, resource: Resource, action: Action) -> Result<Decision> {
        // NF-20: a capability-scoped agent token's `repo_ids` (the only
        // half of `AgentScope` this function ever reads — see `Claims::
        // agent_scope`'s own doc for why `path_globs`/`tool_allowlist`
        // are checked one layer up instead) **attenuates**, never
        // widens: checked first, before the memo lookup and before this
        // resource's own casbin decision, and never itself memoized —
        // the memo's key is `(subject, org_path, action)` with no token
        // identity in it, so caching a scope-narrowed denial under that
        // key would wrongly deny (or the reverse, wrongly allow) a later,
        // unscoped call from the very same subject. A repo-scoped token
        // used against anything other than a `Resource::Repository` in
        // its own set (including every `Resource::Organization`) is
        // refused outright: the scope names specific repositories, not
        // an org-tree standing to inherit from.
        if let Some(repo_ids) = &claims.agent_scope.repo_ids {
            let in_scope = matches!(resource, Resource::Repository(id) if repo_ids.contains(&id));
            if !in_scope {
                return Err(Error::Forbidden(format!(
                    "subject {} presented a token scoped to a specific repository set that does not include this resource",
                    claims.subject
                )));
            }
        }

        let facts = self.resource_facts_of(resource).await?;
        let Some(org_path) = facts.org_path else {
            // NF-12: `tracing::warn!`, not `debug!`, regardless of which
            // branch below fires — so any remaining org-less traffic is
            // visible in logs *before* strict mode is flipped on, not
            // just after (the whole point of running with it off for a
            // while first).
            if self.strict_org_scoping.load(Ordering::Relaxed) {
                tracing::warn!(
                    subject = %claims.subject,
                    action = action.as_str(),
                    "denied: resource is outside the org tree and strict mode is enabled (NF-12)"
                );
                // Unscoped resources never consult a policy, so they never
                // touch the memo either — there is nothing to cache, in
                // either mode.
                return Err(Error::Forbidden(format!(
                    "subject {} may not {} an org-less resource under strict mode",
                    claims.subject,
                    action.as_str()
                )));
            }
            tracing::warn!(
                subject = %claims.subject,
                action = action.as_str(),
                "authorization skipped: resource is outside the org tree (P1-5 unscoped default, strict mode is off)"
            );
            return Ok(Decision::AllowedUnscoped);
        };

        // NF-9/NF-36: an `internal` *or* `public` repository's `Read` is
        // allowed for any authenticated caller, resolved *before* the
        // memo lookup and **never inserted into it**. This has to bypass
        // the memo entirely, not just be computed ahead of it: the memo's
        // key is `(subject, org_path, action)` — no repo id — so caching
        // this repo-specific allow under that key would leak it to every
        // other (private) repository sharing the same org and action, the
        // exact trap this plan row names. `public` widens `internal`'s
        // own read visibility strictly (public ⊇ internal for an
        // *authenticated* caller — the extra reach `public` grants over
        // `internal` is anonymous access, handled separately by
        // `enforce_anonymous`, never here).
        if action == Action::Read && matches!(facts.repo_visibility, Some(RepoVisibility::Internal) | Some(RepoVisibility::Public)) {
            tracing::debug!(
                subject = %claims.subject, org_path = %org_path, visibility = ?facts.repo_visibility,
                "read allowed: repository visibility is internal or public (NF-9/NF-36), not memoized"
            );
            return Ok(Decision::Allowed);
        }
        // NF-9b: an archived repository denies `Write` only — `Admin`
        // (and `Read`/`Grant`) stay live so `PATCH /repos/{id}` can still
        // unarchive it. Same never-memoized reasoning as visibility above:
        // archive state is per-repository, the memo key is not.
        if action == Action::Write && facts.repo_archived {
            return Err(Error::Forbidden(format!("repository at org {org_path} is archived and cannot be written to")));
        }

        let key = (claims.subject.clone(), org_path.clone(), action.as_str());
        {
            let memo = self.memo.lock().await;
            if let Some(entry) = memo.get(&key) {
                if entry.inserted_at.elapsed() < self.memo_ttl {
                    self.memo_hits.fetch_add(1, Ordering::Relaxed);
                    return Self::outcome_to_decision(&entry.outcome);
                }
            }
        }
        self.memo_misses.fetch_add(1, Ordering::Relaxed);

        let enforcer = self.enforcer.read().await;
        let allowed = enforcer
            .enforce((claims.subject.as_str(), org_path.as_str(), action.as_str()))
            .map_err(|e| Error::Other(format!("authorization check failed: {e}")))?;
        drop(enforcer);

        let outcome = if allowed {
            CachedOutcome::Allowed
        } else {
            // The message is for our logs; handlers must not echo it back.
            CachedOutcome::Denied(format!("subject {} may not {} at org {org_path}", claims.subject, action.as_str()))
        };
        self.memo.lock().await.insert(key, MemoEntry { outcome: outcome.clone(), inserted_at: Instant::now() });
        Self::outcome_to_decision(&outcome)
    }

    async fn enforce_anonymous(&self, resource: Resource, action: Action) -> Result<Decision> {
        if action != Action::Read {
            return Err(Error::Forbidden(format!("{} requires authentication", action.as_str())));
        }
        let Resource::Repository(repo_id) = resource else {
            return Err(Error::Forbidden("only a repository may be read anonymously".to_string()));
        };
        let facts = self.resource_facts_of(resource).await?;
        if facts.repo_visibility == Some(RepoVisibility::Public) {
            tracing::debug!(repo_id = %repo_id, "anonymous read allowed: repository visibility is public (NF-36)");
            Ok(Decision::Allowed)
        } else {
            Err(Error::Forbidden(format!("repository {repo_id} is not publicly readable")))
        }
    }

    async fn invalidate(&self, org_path: &str) -> Result<()> {
        {
            let mut enforcer = self.enforcer.write().await;
            enforcer
                .load_policy()
                .await
                .map_err(|e| Error::Other(format!("failed to reload the authorization policy: {e}")))?;
        }
        // Drop every memo entry whose org scope is at-or-below `org_path` —
        // the same [`org_scope_match`] the matcher itself uses, so "does
        // this binding apply here" and "does this invalidation reach here"
        // are answered by the same one function, not two that could drift
        // apart. Entries for unrelated org subtrees are untouched.
        self.memo.lock().await.retain(|(_, entry_org_path, _), _| !org_scope_match(entry_org_path, org_path));
        // Finding 3's cache needs the same scoped purge for the same
        // reason: a move/rename changes `organization.path`, so a cached
        // `resource_facts_of` answer for a resource in the affected
        // subtree is exactly as stale as a memo entry would be — and
        // unlike the memo (short TTL, self-heals fast), this cache's TTL
        // is long enough that leaving it unpurged would mean evaluating
        // decisions against a pre-move tree position for up to a minute.
        // NF-9/NF-9b reuse this exact same purge for their own staleness
        // bound: a repository-visibility/archive write calls `invalidate`
        // with the repo's own org path (`repos.rs`), which evicts this
        // cached entry just as surely as an org move would, forcing the
        // next decision to re-fetch the row and see the new value.
        self.org_path_cache
            .retain(|_resource, facts| !facts.org_path.as_deref().is_some_and(|p| org_scope_match(p, org_path)));
        Ok(())
    }

    fn set_strict_org_scoping(&self, strict: bool) {
        self.strict_org_scoping.store(strict, Ordering::Relaxed);
    }

    fn is_strict_org_scoping(&self) -> bool {
        self.strict_org_scoping.load(Ordering::Relaxed)
    }

    async fn set_keycloak_admin_client(&self, client: Arc<crate::keycloak_admin::KeycloakAdminClient>) {
        *self.keycloak.lock().await = Some(client);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_parse_is_the_real_inverse_of_as_str_and_rejects_everything_else() {
        for action in [Action::Read, Action::Write, Action::Admin, Action::Grant] {
            assert_eq!(Action::parse(action.as_str()), Some(action), "parse(as_str()) must round-trip for {action:?}");
        }
        assert_eq!(Action::parse("READ"), None, "case must not be silently coerced");
        assert_eq!(Action::parse("owner"), None, "a Role name is not an Action");
        assert_eq!(Action::parse(""), None);
    }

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
