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

use auth::authz::{Action, Authorizer, CasbinAuthorizer, Decision, Resource};
use auth::Claims;
use common::{Error, OrgId, OrgSlug, RepoId, RepoPath};
use metadata::{
    Effect, MetadataRepository, OrganizationRepository, PostgresMetadataRepository,
    PostgresOrganizationRepository, PostgresRoleBindingRepository, Role, RoleBindingRepository,
};
use std::sync::Arc;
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
        let pool = test_support::ephemeral_db_pool().await;
        let metadata: Arc<dyn MetadataRepository> = Arc::new(PostgresMetadataRepository::new(pool.clone()));
        let orgs: Arc<dyn OrganizationRepository> = Arc::new(PostgresOrganizationRepository::new(pool.clone()));
        let bindings: Arc<dyn RoleBindingRepository> = Arc::new(PostgresRoleBindingRepository::new(pool));
        let authorizer = CasbinAuthorizer::new(bindings.clone(), metadata.clone(), orgs.clone()).await.unwrap();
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

    async fn bind(&self, org: OrgId, subject: &str, role: Role, effect: Effect) {
        self.bindings.create_binding(Uuid::new_v4(), org, subject, role, effect).await.unwrap();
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

    let binding_id = Uuid::new_v4();
    f.bindings.create_binding(binding_id, org, "temp", Role::Developer, Effect::Allow).await.unwrap();
    f.assert_allowed("temp", Resource::Repository(repo), Action::Write).await;

    f.bindings.delete_binding(binding_id).await.unwrap();
    f.assert_denied("temp", Resource::Repository(repo), Action::Write).await;
}

/// Moving an org node re-parents its policy with it: P1-4's cascade
/// rewrites descendants' `ltree` paths, and because resolution matches on
/// those paths, the subtree immediately inherits from its *new* ancestor
/// and stops inheriting from its old one. Nothing in `auth` knows a move
/// happened — which is the point.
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

    f.orgs.move_organization(child, Some(new_parent)).await.unwrap();

    f.assert_denied("alice", Resource::Repository(repo), Action::Write).await;
    f.assert_allowed("bob", Resource::Repository(repo), Action::Write).await;
}
