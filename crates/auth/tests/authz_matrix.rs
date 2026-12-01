//! P1-5's permission matrix — the DoD's "inherit-allow, override-deny,
//! override-allow, most-specific-wins, 100% pass".
//!
//! Every case runs against **real Postgres** (`test_support::ephemeral_db_pool`),
//! real `ltree` org trees, and the real casbin enforcer — no in-memory
//! policy, no `.csv`, no stubbed repository. What each test asserts is the
//! outcome of `Authorizer::enforce`, so a regression anywhere in the chain
//! (the SQL ordering, the adapter's insertion order, the matcher, the
//! effector) fails it.
//!
//! **Each case asserts both directions.** A test that only ever checks
//! "allowed" would still pass if authorization were removed entirely — so
//! every scenario below pins at least one denial too, and
//! [`a_subject_with_no_bindings_is_denied`] exists specifically to prove the
//! default is closed for org-scoped resources.
//!
//! **P1-6 addition:** the cache tests near the bottom of this file use
//! [`Fixture::with_ttl`] rather than [`Fixture::new`]'s production default,
//! so they can control exactly when the per-decision memo expires instead
//! of waiting out 30 real seconds.

use auth::authz::{Action, Authorizer, CasbinAuthorizer, Decision, Resource};
use auth::keycloak_admin::KeycloakAdminClient;
use auth::Claims;
use common::{Error, OrgId, OrgSlug, RepoId, RepoPath};
use metadata::{
    Effect, MetadataRepository, OrganizationRepository, PostgresMetadataRepository,
    PostgresOrganizationRepository, PostgresRoleBindingRepository, RepoVisibility, Role, RoleBindingRepository,
};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Everything a scenario needs: the three repositories the authorizer is
/// built from, plus the authorizer itself.
struct Fixture {
    authorizer: CasbinAuthorizer,
    metadata: Arc<dyn MetadataRepository>,
    orgs: Arc<dyn OrganizationRepository>,
    bindings: Arc<dyn RoleBindingRepository>,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_ttl(Duration::from_secs(30)).await
    }

    async fn with_ttl(memo_ttl: Duration) -> Self {
        let pool = test_support::ephemeral_db_pool().await;
        let metadata: Arc<dyn MetadataRepository> = Arc::new(PostgresMetadataRepository::new(pool.clone()));
        let orgs: Arc<dyn OrganizationRepository> = Arc::new(PostgresOrganizationRepository::new(pool.clone()));
        let bindings: Arc<dyn RoleBindingRepository> = Arc::new(PostgresRoleBindingRepository::new(pool));
        let authorizer =
            CasbinAuthorizer::with_memo_ttl(bindings.clone(), metadata.clone(), orgs.clone(), memo_ttl)
                .await
                .unwrap();
        Self { authorizer, metadata, orgs, bindings }
    }

    /// A fresh root org. Every scenario builds its own tree with
    /// uuid-suffixed slugs, because `ephemeral_db_pool` gives one database
    /// per test *binary* — the tests share a database and must not share a
    /// tree.
    async fn org(&self, parent: Option<OrgId>, prefix: &str) -> OrgId {
        let id = OrgId::generate();
        let slug = OrgSlug::new(format!("{prefix}_{}", Uuid::new_v4().simple())).unwrap();
        self.orgs.create_organization(id, parent, prefix, slug).await.unwrap();
        id
    }

    async fn repo_in(&self, org: Option<OrgId>) -> RepoId {
        let id = RepoId::generate();
        let path = RepoPath::new(format!("repo-{}", Uuid::new_v4().simple())).unwrap();
        self.metadata.create_repository(id, path, org.map(|o| o.as_uuid()), "/data/repos/x.git").await.unwrap();
        id
    }

    /// Creates a binding **and invalidates**, mirroring what a real caller
    /// (`apps/server/src/role_bindings.rs`, P1-6) does after the same
    /// write. Since `enforce` no longer reloads on every call (P1-6), a
    /// binding created without this would be invisible to the enforcer for
    /// the rest of the test — this is the fixture's version of "the
    /// process that just wrote it invalidates synchronously."
    async fn bind(&self, org: OrgId, subject: &str, role: Role, effect: Effect) {
        self.bindings.create_binding(Uuid::new_v4(), org, subject, role, effect).await.unwrap();
        let org_path = self.orgs.get_organization(org).await.unwrap().path;
        self.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// NF-9: sets a repository's visibility and invalidates, mirroring
    /// what `repos.rs`'s real `PATCH /repos/{id}` handler does after the
    /// same write — same "the fixture is the real caller's shape"
    /// reasoning as `bind`.
    async fn set_visibility(&self, org: OrgId, repo: RepoId, visibility: RepoVisibility) {
        self.metadata.set_repository_visibility(repo, visibility).await.unwrap();
        let org_path = self.orgs.get_organization(org).await.unwrap().path;
        self.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// NF-9b: archives/unarchives a repository and invalidates, same
    /// reasoning as `set_visibility` above.
    async fn set_archived(&self, org: OrgId, repo: RepoId, archived: bool) {
        self.metadata.set_repository_archived(repo, archived).await.unwrap();
        let org_path = self.orgs.get_organization(org).await.unwrap().path;
        self.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// NF-25: a **repo-scoped** binding — lazily creates `repo`'s own
    /// synthetic node under `org` (mirroring what a real `POST
    /// /repos/{id}/role-bindings` handler does), binds there, and
    /// invalidates at `org`'s own (real) path, **not** the repo node's
    /// deeper one. `Authorizer::invalidate` purges cache entries whose
    /// *own* resolved path is at-or-below the path given — a prior
    /// `enforce` call against this same repo (before its node existed)
    /// may have cached `resource_facts_of`'s answer at the *org's* path,
    /// which is an ancestor of the node's path, not a descendant, so
    /// invalidating at the node's own path would never reach it. Found by
    /// hand in `apps/server`'s equivalent real HTTP handler (a real grant
    /// that still 403'd on the very next request) — fixed there and
    /// mirrored here so this fixture matches the real caller's shape.
    async fn bind_repo(&self, org: OrgId, repo: RepoId, subject: &str, role: Role, effect: Effect) {
        let node = self.orgs.get_or_create_repo_node(repo, org).await.unwrap();
        self.bindings.create_binding(Uuid::new_v4(), node.id, subject, role, effect).await.unwrap();
        let org_path = self.orgs.get_organization(org).await.unwrap().path;
        self.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// NF-26: a **team-scoped** binding (`subject: "team:<group_id>"`) —
    /// the real Keycloak group's own id is the stable join key, never its
    /// display name (see `authz.rs::TEAM_SUBJECT_PREFIX`'s own doc).
    /// Requires `with_keycloak` to have wired a real client in first, same
    /// as any other test needing it explicitly opts in (most of this
    /// file's scenarios never call it).
    async fn bind_team(&self, org: OrgId, group_id: &str, role: Role, effect: Effect) {
        self.bindings.create_binding(Uuid::new_v4(), org, &format!("team:{group_id}"), role, effect).await.unwrap();
        let org_path = self.orgs.get_organization(org).await.unwrap().path;
        self.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// Wires a real `KeycloakAdminClient` (the real dev Keycloak,
    /// `platform-server`'s own service account — the exact production
    /// credential path, never a mock) into this fixture's authorizer, for
    /// scenarios that actually exercise team-binding expansion.
    async fn with_keycloak(self) -> Self {
        self.authorizer
            .set_keycloak_admin_client(Arc::new(KeycloakAdminClient::new(
                "http://127.0.0.1:8081".to_string(),
                "platform".to_string(),
                "platform-server".to_string(),
                "platform-server-secret".to_string(),
            )))
            .await;
        self
    }

    async fn check(&self, subject: &str, resource: Resource, action: Action) -> common::Result<Decision> {
        self.authorizer.enforce(&Claims::from_subject(subject.to_string()), resource, action).await
    }

    /// Asserts an allow, and returns the decision so a caller can
    /// distinguish a real grant from the unscoped default.
    async fn assert_allowed(&self, subject: &str, resource: Resource, action: Action) -> Decision {
        match self.check(subject, resource, action).await {
            Ok(d) => d,
            Err(e) => panic!("expected {subject} to be allowed to {action:?}, got {e}"),
        }
    }

    async fn assert_denied(&self, subject: &str, resource: Resource, action: Action) {
        match self.check(subject, resource, action).await {
            Err(Error::Forbidden(_)) => {}
            Ok(d) => panic!("expected {subject} to be DENIED {action:?}, but it was allowed ({d:?})"),
            Err(e) => panic!("expected a Forbidden denial for {subject}/{action:?}, got a different error: {e}"),
        }
    }
}

/// **inherit-allow.** A grant sits at an ancestor; the repository's own org
/// node carries nothing at all. Access is still allowed, via inheritance —
/// and the paired denial proves the grant is bounded by the role's action
/// set rather than being a blanket yes.
#[tokio::test]
async fn inherit_allow_a_grant_at_an_ancestor_reaches_a_repo_further_down() {
    let f = Fixture::new().await;
    let root = f.org(None, "acme").await;
    let mid = f.org(Some(root), "platform").await;
    let leaf = f.org(Some(mid), "backend").await;
    let repo = f.repo_in(Some(leaf)).await;

    f.bind(root, "alice", Role::Developer, Effect::Allow).await;

    assert_eq!(f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await, Decision::Allowed);
    f.assert_allowed("alice", Resource::Repository(repo), Action::Write).await;
    // Developer stops there: an inherited grant is not a blank cheque.
    f.assert_denied("alice", Resource::Repository(repo), Action::Admin).await;
    f.assert_denied("alice", Resource::Organization(leaf), Action::Grant).await;
}

/// **override-deny.** An ancestor grants, the repository's own node
/// explicitly denies. The deeper binding wins, so access is denied — while
/// a *sibling* subtree, which the deny does not reach, still inherits the
/// ancestor's grant. Without that second half the test would pass even if
/// `deny` were implemented as "deny everywhere".
#[tokio::test]
async fn override_deny_a_deny_at_the_resources_own_node_beats_an_inherited_allow() {
    let f = Fixture::new().await;
    let root = f.org(None, "acme").await;
    let denied_child = f.org(Some(root), "contractors").await;
    let sibling = f.org(Some(root), "staff").await;
    let denied_repo = f.repo_in(Some(denied_child)).await;
    let sibling_repo = f.repo_in(Some(sibling)).await;

    f.bind(root, "alice", Role::Developer, Effect::Allow).await;
    f.bind(denied_child, "alice", Role::Developer, Effect::Deny).await;

    f.assert_denied("alice", Resource::Repository(denied_repo), Action::Read).await;
    f.assert_denied("alice", Resource::Repository(denied_repo), Action::Write).await;
    f.assert_allowed("alice", Resource::Repository(sibling_repo), Action::Read).await;
    f.assert_allowed("alice", Resource::Repository(sibling_repo), Action::Write).await;
}

/// **override-allow**, both branches the DoD names: the resource's own node
/// grants `allow`, while the ancestor either **explicitly denies** or
/// **says nothing at all**. Either way the deeper allow wins.
///
/// This is §4.4a's worked example ("a contractor's team gets read-only at
/// the division level, but write access explicitly granted on one
/// subgroup") — with one correction the implementation forced, worth
/// stating because it is easy to get backwards: "read-only at the division"
/// is expressed as `allow Reader` **and nothing else**. It is *not*
/// expressed as `allow Reader` + `deny Developer` at the same node —
/// authorization is closed by default, so nothing needs denying to be
/// withheld, and at equal specificity `deny` wins (see
/// [`at_one_node_deny_beats_allow`]), so the same-node `deny Developer`
/// would take `read` away too, Developer's action set being a superset of
/// Reader's. An explicit `deny` is for overriding an *inherited* allow,
/// which is exactly what branch A below does.
#[tokio::test]
async fn override_allow_an_allow_at_the_resources_own_node_beats_an_inherited_deny_or_silence() {
    let f = Fixture::new().await;
    let division = f.org(None, "division").await;
    let subgroup = f.org(Some(division), "one_project").await;
    let other = f.org(Some(division), "other_project").await;
    let subgroup_repo = f.repo_in(Some(subgroup)).await;
    let other_repo = f.repo_in(Some(other)).await;

    // Branch A — ancestor explicitly denies, the subgroup grants anyway.
    f.bind(division, "contractor", Role::Developer, Effect::Deny).await;
    f.bind(subgroup, "contractor", Role::Developer, Effect::Allow).await;
    f.assert_allowed("contractor", Resource::Repository(subgroup_repo), Action::Read).await;
    f.assert_allowed("contractor", Resource::Repository(subgroup_repo), Action::Write).await;
    // Everywhere else under the division, the inherited deny still stands.
    f.assert_denied("contractor", Resource::Repository(other_repo), Action::Read).await;
    f.assert_denied("contractor", Resource::Repository(other_repo), Action::Write).await;

    // Branch B — the ancestor says nothing at all about this subject.
    f.bind(subgroup, "newcomer", Role::Developer, Effect::Allow).await;
    f.assert_allowed("newcomer", Resource::Repository(subgroup_repo), Action::Write).await;
    f.assert_denied("newcomer", Resource::Repository(other_repo), Action::Write).await;

    // And §4.4a's read-only-at-the-division shape, written the way the
    // closed-by-default model actually wants it.
    f.bind(division, "auditor", Role::Reader, Effect::Allow).await;
    f.assert_allowed("auditor", Resource::Repository(other_repo), Action::Read).await;
    f.assert_denied("auditor", Resource::Repository(other_repo), Action::Write).await;
}

/// The equal-specificity tiebreak, pinned as its own behaviour rather than
/// left as an emergent accident: two bindings at the **same** node whose
/// action sets overlap resolve to `deny`. Deterministic (it is an
/// `ORDER BY`, not insertion order) and fail-safe (the safe direction to be
/// wrong in), and the reason the doc above tells admins not to express
/// "read-only" as allow+deny at one node.
#[tokio::test]
async fn at_one_node_deny_beats_allow() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;

    f.bind(org, "alice", Role::Owner, Effect::Allow).await;
    f.bind(org, "alice", Role::Developer, Effect::Deny).await;

    // `read`/`write` are in both roles' sets -> the deny wins.
    f.assert_denied("alice", Resource::Repository(repo), Action::Read).await;
    f.assert_denied("alice", Resource::Repository(repo), Action::Write).await;
    // `admin`/`grant` are only in Owner's set -> nothing contests them.
    f.assert_allowed("alice", Resource::Organization(org), Action::Admin).await;
    f.assert_allowed("alice", Resource::Organization(org), Action::Grant).await;
}

/// **most-specific-wins**, as the general rule rather than a special case:
/// a four-level chain where each level says something different about the
/// same subject, and *only the closest applicable* binding decides — per
/// action, independently.
///
/// The chain, root to leaf:
/// 1. `acme` — allow Owner (read, write, admin, grant)
/// 2. `platform` — deny Maintainer (read, write, admin)
/// 3. `backend` — allow Developer (read, write)
/// 4. `service` — deny Reader (read)
///
/// So for a repo at `service`: **read** is decided at depth 4 (deny),
/// **write** at depth 3 (allow), **admin** at depth 2 (deny), and **grant**
/// at depth 1 (allow) — four different levels winning four different
/// questions, which no "nearest binding decides everything" shortcut and no
/// "any allow wins" / "any deny wins" effector would reproduce.
#[tokio::test]
async fn most_specific_wins_each_action_is_decided_at_its_own_closest_binding() {
    let f = Fixture::new().await;
    let acme = f.org(None, "acme").await;
    let platform = f.org(Some(acme), "platform").await;
    let backend = f.org(Some(platform), "backend").await;
    let service = f.org(Some(backend), "service").await;
    let repo = f.repo_in(Some(service)).await;

    f.bind(acme, "dana", Role::Owner, Effect::Allow).await;
    f.bind(platform, "dana", Role::Maintainer, Effect::Deny).await;
    f.bind(backend, "dana", Role::Developer, Effect::Allow).await;
    f.bind(service, "dana", Role::Reader, Effect::Deny).await;

    f.assert_denied("dana", Resource::Repository(repo), Action::Read).await;
    f.assert_allowed("dana", Resource::Repository(repo), Action::Write).await;
    f.assert_denied("dana", Resource::Organization(service), Action::Admin).await;
    f.assert_allowed("dana", Resource::Organization(service), Action::Grant).await;
}

/// The default is closed. A subject with no binding anywhere is denied
/// every action on an org-scoped resource — the case that makes every
/// "allowed" assertion above mean something.
#[tokio::test]
async fn a_subject_with_no_bindings_is_denied() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Owner, Effect::Allow).await;

    for action in [Action::Read, Action::Write, Action::Admin, Action::Grant] {
        f.assert_denied("mallory", Resource::Repository(repo), action).await;
    }
}

/// A grant is scoped to its own subtree, not to everything that shares a
/// prefix or a name. Pins `org_scope_match`'s label-boundary rule at the
/// level that actually matters — a real, separate org tree.
#[tokio::test]
async fn a_grant_does_not_leak_across_sibling_or_unrelated_trees() {
    let f = Fixture::new().await;
    let acme = f.org(None, "acme").await;
    let widgets = f.org(None, "widgets").await;
    let acme_repo = f.repo_in(Some(acme)).await;
    let widgets_repo = f.repo_in(Some(widgets)).await;

    f.bind(acme, "alice", Role::Owner, Effect::Allow).await;

    f.assert_allowed("alice", Resource::Repository(acme_repo), Action::Write).await;
    f.assert_denied("alice", Resource::Repository(widgets_repo), Action::Write).await;
}

/// A grant flows *down*, never *up*: being an Owner of a subgroup does not
/// make you an Owner of its parent.
#[tokio::test]
async fn a_grant_at_a_child_does_not_reach_its_parent() {
    let f = Fixture::new().await;
    let parent = f.org(None, "acme").await;
    let child = f.org(Some(parent), "platform").await;

    f.bind(child, "alice", Role::Owner, Effect::Allow).await;

    f.assert_allowed("alice", Resource::Organization(child), Action::Admin).await;
    f.assert_denied("alice", Resource::Organization(parent), Action::Admin).await;
}

/// The deliberate, documented gap: a repository outside the org tree has no
/// policy, so any authenticated caller may act on it — today's Phase-0
/// behaviour, preserved. Pinned as a test precisely so it is a *decision*
/// with a visible failure mode, not an accident: if a future change makes
/// org-less resources strict, this test fails and forces the change to be
/// deliberate.
#[tokio::test]
async fn an_org_less_repository_is_unscoped_and_allowed_for_any_authenticated_caller() {
    let f = Fixture::new().await;
    let repo = f.repo_in(None).await;

    for action in [Action::Read, Action::Write, Action::Admin] {
        assert_eq!(
            f.assert_allowed("anyone-at-all", Resource::Repository(repo), action).await,
            Decision::AllowedUnscoped,
            "an org-less repo must report the *unscoped* default, not a real grant"
        );
    }
}

/// NF-12's own red-first acceptance case, verbatim: "a principal with zero
/// bindings clones an org-less repo and gets 403 with the flag on,
/// succeeds with it off." One `Fixture`, the flag flipped both ways, so
/// the only variable between the two assertions is the flag itself.
#[tokio::test]
async fn strict_org_scoping_denies_an_org_less_repository_when_on_and_allows_it_when_off() {
    let f = Fixture::new().await;
    let repo = f.repo_in(None).await;

    f.authorizer.set_strict_org_scoping(true);
    f.assert_denied("anyone-at-all", Resource::Repository(repo), Action::Read).await;

    f.authorizer.set_strict_org_scoping(false);
    assert_eq!(
        f.assert_allowed("anyone-at-all", Resource::Repository(repo), Action::Read).await,
        Decision::AllowedUnscoped,
        "flipping the flag back off must restore the unscoped default immediately, no cache/TTL delay"
    );
}

/// A binding created after the authorizer was constructed takes effect
/// immediately — the property that makes the P1-6 caching task meaningful
/// (and the one a naive "load the policy once at startup" implementation
/// would break).
#[tokio::test]
async fn a_newly_created_binding_takes_effect_on_the_very_next_decision() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;

    f.assert_denied("late", Resource::Repository(repo), Action::Read).await;
    f.bind(org, "late", Role::Reader, Effect::Allow).await;
    f.assert_allowed("late", Resource::Repository(repo), Action::Read).await;
}

/// Revoking a binding takes effect immediately too — the mirror of the
/// test above, and the same discipline P1-3 applied to PAT revocation.
#[tokio::test]
async fn deleting_a_binding_revokes_access_on_the_very_next_decision() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;

    let org_path = f.orgs.get_organization(org).await.unwrap().path;
    let binding_id = Uuid::new_v4();
    f.bindings.create_binding(binding_id, org, "temp", Role::Developer, Effect::Allow).await.unwrap();
    f.authorizer.invalidate(&org_path).await.unwrap();
    f.assert_allowed("temp", Resource::Repository(repo), Action::Write).await;

    f.bindings.delete_binding(binding_id).await.unwrap();
    f.authorizer.invalidate(&org_path).await.unwrap();
    f.assert_denied("temp", Resource::Repository(repo), Action::Write).await;
}

/// Moving an org node re-parents its policy with it: P1-4's cascade
/// rewrites descendants' `ltree` paths, and because resolution matches on
/// those paths, the subtree immediately inherits from its *new* ancestor
/// and stops inheriting from its old one. Nothing in `auth` knows a move
/// happened — which is the point.
///
/// **P1-6 real finding, worth stating explicitly.** A move doesn't touch
/// `org_role_binding` at all, but it *does* change `organization.path` —
/// which is exactly the string `list_policy_lines` bakes into every
/// cached policy line at load time. Without an `invalidate` after the
/// move, `child`'s own direct bindings would keep referring to `child`'s
/// *old* path in the still-cached enforcer, so `org_scope_match` would
/// stop matching them against the new (moved) address at all — not a
/// leak, but a real availability bug (a `deny` meant to override an
/// inherited `allow` would silently stop applying). See
/// `apps/server/src/orgs.rs`'s `move_org`/`rename_org`, which now
/// invalidate for exactly this reason, not just `role_bindings.rs`.
#[tokio::test]
async fn moving_a_subtree_moves_the_grants_it_inherits() {
    let f = Fixture::new().await;
    let old_parent = f.org(None, "acme").await;
    let new_parent = f.org(None, "widgets").await;
    let child = f.org(Some(old_parent), "platform").await;
    let repo = f.repo_in(Some(child)).await;

    f.bind(old_parent, "alice", Role::Developer, Effect::Allow).await;
    f.bind(new_parent, "bob", Role::Developer, Effect::Allow).await;

    f.assert_allowed("alice", Resource::Repository(repo), Action::Write).await;
    f.assert_denied("bob", Resource::Repository(repo), Action::Write).await;

    let old_child_path = f.orgs.get_organization(child).await.unwrap().path;
    f.orgs.move_organization(child, Some(new_parent)).await.unwrap();
    let new_child_path = f.orgs.get_organization(child).await.unwrap().path;
    // Mirrors what a real move handler does: invalidate both the address
    // the subtree used to live at and the one it lives at now. Verified
    // this is load-bearing, not defensive boilerplate: a direct binding
    // on `child` itself (as opposed to on an ancestor, which is all this
    // scenario exercises) silently stops applying after a move without
    // it — confirmed with a throwaway probe before writing this comment,
    // not assumed. See `apps/server/src/orgs.rs`'s `move_org`.
    f.authorizer.invalidate(&old_child_path).await.unwrap();
    f.authorizer.invalidate(&new_child_path).await.unwrap();

    f.assert_denied("alice", Resource::Repository(repo), Action::Write).await;
    f.assert_allowed("bob", Resource::Repository(repo), Action::Write).await;
}

/// The specific shape the test above does **not** exercise: a binding
/// attached directly to the node being moved, not to an ancestor. Without
/// invalidating on both the old and new address, this binding goes dark —
/// confirmed for real with a throwaway probe while building P1-6, not
/// assumed (see the comment on the test above).
#[tokio::test]
async fn moving_a_node_keeps_a_binding_attached_directly_to_it_working() {
    let f = Fixture::new().await;
    let old_parent = f.org(None, "acme").await;
    let new_parent = f.org(None, "widgets").await;
    let child = f.org(Some(old_parent), "platform").await;
    let repo = f.repo_in(Some(child)).await;

    f.bind(child, "carol", Role::Developer, Effect::Allow).await;
    f.assert_allowed("carol", Resource::Repository(repo), Action::Write).await;

    let old_path = f.orgs.get_organization(child).await.unwrap().path;
    f.orgs.move_organization(child, Some(new_parent)).await.unwrap();
    let new_path = f.orgs.get_organization(child).await.unwrap().path;
    f.authorizer.invalidate(&old_path).await.unwrap();
    f.authorizer.invalidate(&new_path).await.unwrap();

    f.assert_allowed("carol", Resource::Repository(repo), Action::Write).await;
}

// ----------------------------------------------------------------------
// P1-6 — the per-decision memo, tested in isolation from the
// enforcer-reload behaviour above. `cache_stats()` (hits, misses) is what
// makes this observable at all: without it, a memo hit and a memo miss
// that happen to agree are indistinguishable from outside.
// ----------------------------------------------------------------------

/// A repeated, identical decision is served from the memo the second time,
/// not recomputed — proven by the hit/miss counters, not by timing (timing
/// a cache in a test is exactly the kind of flaky assertion this project
/// avoids).
#[tokio::test]
async fn a_repeated_identical_decision_is_served_from_the_memo() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Reader, Effect::Allow).await;

    let (hits0, misses0) = f.authorizer.cache_stats();
    f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await;
    f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await;
    let (hits1, misses1) = f.authorizer.cache_stats();

    assert_eq!(misses1 - misses0, 1, "the first check must ask casbin");
    assert_eq!(hits1 - hits0, 1, "the second, identical check must be served from the memo");
}

/// The memo caches **denials** too, not just allows — a decision cache
/// that only remembered "yes" would be a much smaller, much less useful
/// (and much less obviously correct) thing to build.
#[tokio::test]
async fn a_repeated_denial_is_also_served_from_the_memo() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    // No binding for "mallory" anywhere — every check is a denial.

    let (hits0, misses0) = f.authorizer.cache_stats();
    f.assert_denied("mallory", Resource::Repository(repo), Action::Read).await;
    f.assert_denied("mallory", Resource::Repository(repo), Action::Read).await;
    let (hits1, misses1) = f.authorizer.cache_stats();

    assert_eq!(misses1 - misses0, 1);
    assert_eq!(hits1 - hits0, 1, "a cached denial must also be served from the memo, not just a cached allow");
}

/// Different keys never collide in the memo: a different subject, a
/// different action, and a different org each force their own miss, even
/// when everything else about the request is identical.
#[tokio::test]
async fn different_subjects_actions_and_orgs_are_cached_independently() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let org_a = f.org(None, "acme").await;
    let org_b = f.org(None, "widgets").await;
    let repo_a = f.repo_in(Some(org_a)).await;
    let repo_b = f.repo_in(Some(org_b)).await;
    f.bind(org_a, "alice", Role::Owner, Effect::Allow).await;
    f.bind(org_b, "alice", Role::Owner, Effect::Allow).await;

    let (hits0, misses0) = f.authorizer.cache_stats();
    f.assert_allowed("alice", Resource::Repository(repo_a), Action::Read).await; // miss: new key
    f.assert_allowed("alice", Resource::Repository(repo_a), Action::Write).await; // miss: different action
    f.assert_denied("bob", Resource::Repository(repo_a), Action::Read).await; // miss: different subject
    f.assert_allowed("alice", Resource::Repository(repo_b), Action::Read).await; // miss: different org
    let (hits1, misses1) = f.authorizer.cache_stats();
    assert_eq!(hits1 - hits0, 0, "none of these four requests share a key with a prior one");
    assert_eq!(misses1 - misses0, 4);
}

/// A memo entry outlives the TTL window and is still recomputed correctly
/// (not served stale forever, and not panicking) once it expires — the
/// counters confirm the *second* identical check, after the sleep, is a
/// fresh miss rather than a hit.
#[tokio::test]
async fn a_memo_entry_expires_after_its_ttl() {
    let f = Fixture::with_ttl(Duration::from_millis(50)).await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Reader, Effect::Allow).await;

    let (hits0, misses0) = f.authorizer.cache_stats();
    f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await; // miss, populates the memo
    tokio::time::sleep(Duration::from_millis(150)).await;
    f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await; // TTL elapsed: miss again
    let (hits1, misses1) = f.authorizer.cache_stats();

    assert_eq!(hits1 - hits0, 0, "the entry should have expired, not been served as a hit");
    assert_eq!(misses1 - misses0, 2);
}

/// `invalidate` doesn't just reload the enforcer — it also purges the memo,
/// and *only* for the affected subtree. A sibling org's cached decision
/// must survive an invalidation aimed at a different tree entirely.
#[tokio::test]
async fn invalidate_purges_only_the_memo_entries_in_its_own_subtree() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let acme = f.org(None, "acme").await;
    let widgets = f.org(None, "widgets").await;
    let acme_repo = f.repo_in(Some(acme)).await;
    let widgets_repo = f.repo_in(Some(widgets)).await;
    f.bind(acme, "alice", Role::Reader, Effect::Allow).await;
    f.bind(widgets, "alice", Role::Reader, Effect::Allow).await;

    // Warm both entries.
    f.assert_allowed("alice", Resource::Repository(acme_repo), Action::Read).await;
    f.assert_allowed("alice", Resource::Repository(widgets_repo), Action::Read).await;
    let (_, misses_after_warm) = f.authorizer.cache_stats();

    // Invalidate only acme's subtree.
    let acme_path = f.orgs.get_organization(acme).await.unwrap().path;
    f.authorizer.invalidate(&acme_path).await.unwrap();

    let (hits_before, _) = f.authorizer.cache_stats();
    f.assert_allowed("alice", Resource::Repository(acme_repo), Action::Read).await; // acme: purged -> miss
    f.assert_allowed("alice", Resource::Repository(widgets_repo), Action::Read).await; // widgets: untouched -> hit
    let (hits_after, misses_after) = f.authorizer.cache_stats();

    assert_eq!(misses_after - misses_after_warm, 1, "only the invalidated (acme) entry should have missed");
    assert_eq!(hits_after - hits_before, 1, "the untouched (widgets) entry should still have been a hit");
}

/// The DoD's "permission-check latency + cache-hit baselines in context
/// log," pinned as a real, reproducible measurement rather than a one-off
/// number typed into a doc by hand. Run with `--nocapture` to see the raw
/// figures; the assertion only pins the *direction* (cached must be
/// meaningfully faster than a real Postgres-plus-casbin round trip) —
/// timing-based assertions on exact numbers would be flaky by nature on
/// shared/varying hardware, which is exactly why this project avoids them
/// elsewhere too.
#[tokio::test]
async fn cache_hit_and_miss_latency_baseline() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Owner, Effect::Allow).await;

    const N: u32 = 200;

    // Cold: every call is a fresh org lookup + a live casbin `enforce`
    // against the loaded policy (no `load_policy` call any more — that
    // only happens in `invalidate` — but `org_path_of` still does a real
    // Postgres round trip every time, which is the bulk of this cost).
    let mut misses = Vec::with_capacity(N as usize);
    for i in 0..N {
        // A fresh, never-seen-before org per iteration keeps every call a
        // genuine miss — reusing one key would hit the memo from the
        // second call on.
        let org = f.org(None, &format!("cold{i}")).await;
        f.bind(org, "alice", Role::Owner, Effect::Allow).await;
        let repo = f.repo_in(Some(org)).await;
        let start = std::time::Instant::now();
        f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await;
        misses.push(start.elapsed());
    }

    // Warm: the same key, over and over — every call after the first is a
    // memo hit.
    f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await; // warms it
    let mut hits = Vec::with_capacity(N as usize);
    for _ in 0..N {
        let start = std::time::Instant::now();
        f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await;
        hits.push(start.elapsed());
    }

    let avg = |xs: &[std::time::Duration]| xs.iter().sum::<std::time::Duration>() / xs.len() as u32;
    let (avg_miss, avg_hit) = (avg(&misses), avg(&hits));
    println!("P1-6 latency baseline (N={N}): avg miss = {avg_miss:?}, avg hit = {avg_hit:?}");

    let (hits_count, misses_count) = f.authorizer.cache_stats();
    println!("P1-6 cache_stats after this test: hits={hits_count}, misses={misses_count}");

    assert!(
        avg_hit < avg_miss,
        "a memo hit ({avg_hit:?}) should be faster than a miss ({avg_miss:?}) — \
         if this fails, the cache may not be doing anything"
    );
}

/// NF-9: `internal` visibility opens `Read` to any authenticated caller
/// with no binding at all — and does not touch `Write`, which still
/// requires a real grant.
#[tokio::test]
async fn an_internal_repositorys_read_is_open_but_write_still_requires_a_binding() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.set_visibility(org, repo, RepoVisibility::Internal).await;

    // "mallory" has no binding anywhere in this tree.
    f.assert_allowed("mallory", Resource::Repository(repo), Action::Read).await;
    f.assert_denied("mallory", Resource::Repository(repo), Action::Write).await;
}

/// NF-9's named trap #1: the internal-visibility allow must never be
/// memoized under the `(subject, org_path, action)` key — that key carries
/// no repo id, so caching this repo-specific allow there would leak it to
/// every other (private) repository sharing the same org, subject, and
/// action.
#[tokio::test]
async fn an_internal_repositorys_read_allow_is_never_memoized_onto_a_private_sibling() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let org = f.org(None, "acme").await;
    let internal_repo = f.repo_in(Some(org)).await;
    let private_repo = f.repo_in(Some(org)).await; // stays at its 'private' default
    f.set_visibility(org, internal_repo, RepoVisibility::Internal).await;

    f.assert_allowed("mallory", Resource::Repository(internal_repo), Action::Read).await;
    // If the allow above had been written into the shared memo key, this
    // would incorrectly hit that entry and return Allowed too.
    f.assert_denied("mallory", Resource::Repository(private_repo), Action::Read).await;
}

/// NF-9's named trap #2: flipping a repository back to `private` must deny
/// the very next read, not after the memo/`org_path_cache` TTL — the same
/// synchronous-invalidation property `invalidate_purges_only_the_memo_entries_in_its_own_subtree`
/// already proves for role bindings, now proven for visibility too.
#[tokio::test]
async fn flipping_a_repository_to_private_denies_the_very_next_read() {
    let f = Fixture::with_ttl(Duration::from_secs(60)).await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.set_visibility(org, repo, RepoVisibility::Internal).await;
    f.assert_allowed("mallory", Resource::Repository(repo), Action::Read).await;

    f.set_visibility(org, repo, RepoVisibility::Private).await;
    f.assert_denied("mallory", Resource::Repository(repo), Action::Read).await;
}

/// NF-36: `enforce_anonymous`'s permission matrix — the anonymous-caller
/// analog of the `enforce` cases just above. Each case pins both
/// directions, same discipline this whole file's own doc names.
#[tokio::test]
async fn a_public_repositorys_read_is_open_to_an_anonymous_caller_but_nothing_else_is() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.set_visibility(org, repo, RepoVisibility::Public).await;

    match f.authorizer.enforce_anonymous(Resource::Repository(repo), Action::Read).await {
        Ok(Decision::Allowed) => {}
        other => panic!("expected an anonymous Read of a public repo to be allowed, got {other:?}"),
    }
    // Write/Admin/Grant stay closed to anonymous regardless of visibility
    // -- `public` is a read-visibility switch, same as `internal`.
    for action in [Action::Write, Action::Admin, Action::Grant] {
        match f.authorizer.enforce_anonymous(Resource::Repository(repo), action).await {
            Err(Error::Forbidden(_)) => {}
            other => panic!("expected anonymous {action:?} of a public repo to be denied, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_private_or_internal_repositorys_read_is_denied_to_an_anonymous_caller() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let private_repo = f.repo_in(Some(org)).await; // stays at its 'private' default
    let internal_repo = f.repo_in(Some(org)).await;
    f.set_visibility(org, internal_repo, RepoVisibility::Internal).await;

    for repo in [private_repo, internal_repo] {
        match f.authorizer.enforce_anonymous(Resource::Repository(repo), Action::Read).await {
            Err(Error::Forbidden(_)) => {}
            other => panic!("expected anonymous Read of a non-public repo to be denied, got {other:?}"),
        }
    }
}

/// The org-less analog of `enforce`'s own `AllowedUnscoped` default --
/// deliberately the *opposite* default for an anonymous caller. An
/// authenticated caller reaching an org-less repository is allowed by
/// default (Phase-0 behaviour, preserved); an anonymous one reaching the
/// exact same repository must still be denied, since an org-less
/// repository carries no `visibility` value at all to ever have been set
/// to `public` in the first place.
#[tokio::test]
async fn an_org_less_repositorys_read_is_denied_to_an_anonymous_caller_even_though_it_is_allowed_unscoped_for_an_authenticated_one() {
    let f = Fixture::new().await;
    let repo = f.repo_in(None).await;

    f.assert_allowed("mallory", Resource::Repository(repo), Action::Read).await;
    match f.authorizer.enforce_anonymous(Resource::Repository(repo), Action::Read).await {
        Err(Error::Forbidden(_)) => {}
        other => panic!("expected anonymous Read of an org-less repository to be denied, got {other:?}"),
    }
}

/// No "public org" concept exists — an anonymous caller is refused
/// outright for an `Organization` resource, never consulting casbin.
#[tokio::test]
async fn an_organization_resource_is_never_anonymously_readable() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    match f.authorizer.enforce_anonymous(Resource::Organization(org), Action::Read).await {
        Err(Error::Forbidden(_)) => {}
        other => panic!("expected an anonymous Read of an Organization resource to be denied, got {other:?}"),
    }
}

/// NF-9b: an archived repository denies `Write` only — `Read` and `Admin`
/// resolve exactly as they would for an unarchived repository.
#[tokio::test]
async fn an_archived_repository_denies_write_but_admin_and_read_stay_live() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Owner, Effect::Allow).await;
    f.set_archived(org, repo, true).await;

    f.assert_denied("alice", Resource::Repository(repo), Action::Write).await;
    f.assert_allowed("alice", Resource::Repository(repo), Action::Read).await;
    f.assert_allowed("alice", Resource::Repository(repo), Action::Admin).await;
}

/// NF-9b's own named test: unarchiving is itself an `Admin` action, so an
/// archived repository must not deny the operation that reverses it — the
/// "obvious" wrong implementation ("archive denies everything but Read")
/// would brick the repository permanently, with no path back.
#[tokio::test]
async fn an_archived_repository_can_still_be_unarchived_by_an_admin() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Owner, Effect::Allow).await;
    f.set_archived(org, repo, true).await;

    f.assert_allowed("alice", Resource::Repository(repo), Action::Admin).await;
    f.set_archived(org, repo, false).await;
    f.assert_allowed("alice", Resource::Repository(repo), Action::Write).await;
}

/// NF-20's own named test: a token scoped to `repo_a` must be denied
/// `repo_b` even though the *subject itself* genuinely holds `Owner` at
/// the org both repos share — real, unscoped `alice` is allowed on both;
/// a scoped-down copy of the exact same subject must be denied on the
/// one outside its scope. Proves attenuation, not merely "a scope field
/// exists somewhere."
#[tokio::test]
async fn a_repo_scoped_token_is_denied_a_repo_its_own_subject_is_allowed() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo_a = f.repo_in(Some(org)).await;
    let repo_b = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Owner, Effect::Allow).await;

    // The unscoped subject really is allowed on both -- the baseline the
    // scoped token below must be narrower than.
    f.assert_allowed("alice", Resource::Repository(repo_a), Action::Read).await;
    f.assert_allowed("alice", Resource::Repository(repo_b), Action::Read).await;

    let scoped = Claims::from_subject_scoped("alice".to_string(), auth::pat::AgentScope { repo_ids: Some(vec![repo_a]), path_globs: None, tool_allowlist: None, agent_run_id: None , mcp_connections: None});
    assert!(f.authorizer.enforce(&scoped, Resource::Repository(repo_a), Action::Read).await.is_ok(), "in-scope repo must still be allowed");
    let denied = f.authorizer.enforce(&scoped, Resource::Repository(repo_b), Action::Read).await;
    assert!(matches!(denied, Err(Error::Forbidden(_))), "out-of-scope repo must be denied even though the real subject is allowed, got {denied:?}");

    // An org-level resource is refused outright for a repo-scoped token,
    // not silently intersected against some org standing.
    let denied_org = f.authorizer.enforce(&scoped, Resource::Organization(org), Action::Read).await;
    assert!(matches!(denied_org, Err(Error::Forbidden(_))), "a repo-scoped token must never reach an org-level resource, got {denied_org:?}");
}

/// A repo-scoped denial must never pollute the per-decision memo under
/// the plain `(subject, org_path, action)` key -- an unscoped call from
/// the very same subject, right after, must still see its own real,
/// unscoped answer.
#[tokio::test]
async fn a_repo_scoped_denial_does_not_poison_the_memo_for_the_unscoped_subject() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo_a = f.repo_in(Some(org)).await;
    let repo_b = f.repo_in(Some(org)).await;
    f.bind(org, "alice", Role::Owner, Effect::Allow).await;

    let scoped = Claims::from_subject_scoped("alice".to_string(), auth::pat::AgentScope { repo_ids: Some(vec![repo_a]), path_globs: None, tool_allowlist: None, agent_run_id: None , mcp_connections: None});
    assert!(f.authorizer.enforce(&scoped, Resource::Repository(repo_b), Action::Read).await.is_err());

    f.assert_allowed("alice", Resource::Repository(repo_b), Action::Read).await;
}

/// NF-25's core proof: a repo-scoped binding grants access to *exactly*
/// that repository — a sibling repo in the same org, with no repo-level
/// binding of its own and no org-level grant either, stays denied by
/// default. Without this second half, a repo-scoped grant that actually
/// leaked org-wide would still pass a test that only checked the one repo.
#[tokio::test]
async fn repo_scoped_allow_reaches_exactly_that_repo_not_its_org_siblings() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo_a = f.repo_in(Some(org)).await;
    let repo_b = f.repo_in(Some(org)).await;

    // No org-level binding at all -- bob's only standing anywhere is this
    // one repo-scoped grant.
    f.bind_repo(org, repo_a, "bob", Role::Developer, Effect::Allow).await;

    f.assert_allowed("bob", Resource::Repository(repo_a), Action::Read).await;
    f.assert_allowed("bob", Resource::Repository(repo_a), Action::Write).await;
    f.assert_denied("bob", Resource::Repository(repo_a), Action::Admin).await;
    f.assert_denied("bob", Resource::Repository(repo_b), Action::Read).await;
    f.assert_denied("bob", Resource::Organization(org), Action::Read).await;
}

/// NF-25's most-specific-wins, one level deeper than the existing
/// org-vs-org-child cases above: an org-level `allow` reaches the repo by
/// inheritance, but a `deny` at the repo's *own* synthetic node — deeper
/// still — wins, exactly the same override-deny rule §4.4a already
/// specifies for org nodes. Proves `org_scope_match`'s ancestor-prefix
/// test and `list_policy_lines`'s `nlevel(path) DESC` ordering both treat
/// a repo node as just another, deeper tree node, with no special-casing
/// needed anywhere in `crates/auth`.
#[tokio::test]
async fn repo_scoped_deny_beats_an_inherited_org_level_allow() {
    let f = Fixture::new().await;
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;
    let other_repo = f.repo_in(Some(org)).await;

    f.bind(org, "carol", Role::Developer, Effect::Allow).await;
    f.bind_repo(org, repo, "carol", Role::Developer, Effect::Deny).await;

    f.assert_denied("carol", Resource::Repository(repo), Action::Write).await;
    // The sibling repo (no repo-level override) still inherits the org's
    // own allow -- the deny is scoped to `repo` alone, not the whole org.
    f.assert_allowed("carol", Resource::Repository(other_repo), Action::Write).await;
}

/// The `enforce`-level counterpart to `organization::tests::
/// moving_the_parent_org_rewrites_a_repo_nodes_path_too` (`crates/metadata`)
/// — that test proves the *storage* survives a re-parent; this one proves
/// the survived path is still what the *authorizer* actually evaluates
/// against. Binds at the repo's own node, moves its org, and confirms the
/// grant is neither lost nor accidentally widened to the new parent's
/// other children.
#[tokio::test]
async fn a_repo_scoped_binding_survives_its_org_being_moved() {
    let f = Fixture::new().await;
    let acme = f.org(None, "acme").await;
    let repo = f.repo_in(Some(acme)).await;
    f.bind_repo(acme, repo, "dave", Role::Reader, Effect::Allow).await;
    f.assert_allowed("dave", Resource::Repository(repo), Action::Read).await;

    let widgets = f.org(None, "widgets").await;
    let widgets_repo = f.repo_in(Some(widgets)).await;
    // Same both-addresses invalidation the real `orgs::move_org` handler
    // performs (its own doc: a move changes the exact string every
    // binding in the subtree is cached under, so both the pre- and
    // post-move path need purging) -- calling `move_organization` on the
    // trait directly, as this test does, means replicating that by hand.
    // Invalidating at `acme`'s *own* old/new path (rather than the repo
    // node's) is sufficient: the repo node's cached path, before and
    // after, is a descendant of `acme`'s in both cases, so
    // `org_scope_match` reaches it either way — no repo-node-specific
    // invalidation needed here, exactly as none exists in the real
    // `move_org` handler either.
    let old_acme_path = f.orgs.get_organization(acme).await.unwrap().path;
    let moved = f.orgs.move_organization(acme, Some(widgets)).await.unwrap();
    f.authorizer.invalidate(&old_acme_path).await.unwrap();
    f.authorizer.invalidate(&moved.path).await.unwrap();

    f.assert_allowed("dave", Resource::Repository(repo), Action::Read).await;
    // Never widened to `widgets`' own pre-existing repo, which dave has
    // no binding on at all.
    f.assert_denied("dave", Resource::Repository(widgets_repo), Action::Read).await;
}

/// The master-realm bootstrap admin (`docker-compose.yml`'s
/// `KEYCLOAK_ADMIN`/`KEYCLOAK_ADMIN_PASSWORD`) — used only to set up a
/// real, disposable group+member fixture; never the credential the code
/// under test itself uses (that's `KeycloakAdminClient`'s own service
/// account, wired in by `Fixture::with_keycloak`).
async fn keycloak_bootstrap_admin_token() -> String {
    #[derive(serde::Deserialize)]
    struct TokenResponse {
        access_token: String,
    }
    reqwest::Client::new()
        .post("http://127.0.0.1:8081/realms/master/protocol/openid-connect/token")
        .form(&[("grant_type", "password"), ("client_id", "admin-cli"), ("username", "admin"), ("password", "admin")])
        .send()
        .await
        .expect("admin token request should complete")
        .json::<TokenResponse>()
        .await
        .expect("admin token response should be JSON")
        .access_token
}

/// Creates a real, uniquely-named Keycloak group with `demo` (the realm's
/// own real seed user) as its one real member — returns `(group_id,
/// demo_sub)`, both real Keycloak ids, never fabricated.
async fn create_real_team_with_demo_as_member() -> (String, String) {
    let token = keycloak_bootstrap_admin_token().await;
    let http = reqwest::Client::new();
    let name = format!("nf26-authz-team-{}", Uuid::new_v4().simple());
    let create_resp = http
        .post("http://127.0.0.1:8081/admin/realms/platform/groups")
        .bearer_auth(&token)
        .json(&serde_json::json!({ "name": name }))
        .send()
        .await
        .expect("group creation request should complete");
    assert!(create_resp.status().is_success(), "group creation should succeed, got {}", create_resp.status());
    let location = create_resp.headers().get("location").expect("group creation should return a Location header").to_str().unwrap().to_string();
    let group_id = location.rsplit('/').next().unwrap().to_string();

    let users: serde_json::Value = http
        .get("http://127.0.0.1:8081/admin/realms/platform/users?username=demo&exact=true")
        .bearer_auth(&token)
        .send()
        .await
        .expect("user lookup should complete")
        .json()
        .await
        .expect("user lookup response should be JSON");
    let demo_sub = users[0]["id"].as_str().expect("demo user should exist").to_string();

    let join_resp = http
        .put(format!("http://127.0.0.1:8081/admin/realms/platform/users/{demo_sub}/groups/{group_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("group-join request should complete");
    assert!(join_resp.status().is_success(), "adding demo to the test team should succeed, got {}", join_resp.status());

    (group_id, demo_sub)
}

/// **NF-26's core proof**: a `team:<group_id>` binding grants access to
/// exactly the group's *real, current* Keycloak members — resolved via
/// the real Admin API at policy-load time (the "expansion" fork NF-26's
/// own DoD resolved in favor of, over a 4th casbin model dimension), never
/// a member who was never actually added, and never anyone at all before
/// the client is configured.
#[tokio::test]
async fn team_scoped_binding_expands_to_its_real_current_keycloak_members() {
    let f = Fixture::new().await.with_keycloak().await;
    let org = f.org(None, "acme").await;
    let (group_id, demo_sub) = create_real_team_with_demo_as_member().await;

    f.bind_team(org, &group_id, Role::Developer, Effect::Allow).await;

    // The real member, addressed by their real sub -- not the literal
    // "team:<group_id>" string, which the matcher never sees directly.
    f.assert_allowed(&demo_sub, Resource::Organization(org), Action::Read).await;
    f.assert_allowed(&demo_sub, Resource::Organization(org), Action::Write).await;
    // A subject who was never added to the group gets nothing from this
    // binding -- the expansion is real membership, not a blanket grant.
    f.assert_denied("someone-not-in-the-team", Resource::Organization(org), Action::Read).await;
}

/// A team binding referencing a group that doesn't exist (or does, but
/// with a client never configured) must resolve to *zero* members — fail
/// closed, not fail open, and never poison unrelated bindings loaded in
/// the same `load_policy()` pass.
#[tokio::test]
async fn a_team_binding_with_no_keycloak_client_configured_grants_nobody_but_does_not_break_other_bindings() {
    let f = Fixture::new().await; // deliberately no `.with_keycloak()`
    let org = f.org(None, "acme").await;
    let repo = f.repo_in(Some(org)).await;

    f.bind_team(org, "00000000-0000-0000-0000-000000000000", Role::Owner, Effect::Allow).await;
    // An ordinary, unrelated binding in the very same `load_policy()`
    // pass -- proves the missing-client team line didn't take the whole
    // reload down with it.
    f.bind(org, "eve", Role::Reader, Effect::Allow).await;

    f.assert_denied("anyone", Resource::Repository(repo), Action::Read).await;
    f.assert_allowed("eve", Resource::Repository(repo), Action::Read).await;
}
