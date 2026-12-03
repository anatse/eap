//! `ORG_ROLE_BINDING` — the policy store (P1-5, `P1-T3b`,
//! `ARCHITECTURE.md` §4.4 ERD / §4.4a / §3.3's "Policy Store").
//!
//! A binding grants (`allow`) or refuses (`deny`) a **role at a node** in
//! the org tree, and applies to that node and everything below it. The
//! **most specific** applicable binding wins — and "most specific" is
//! exactly `nlevel(organization.path)`, so the ordering that resolution
//! depends on is produced here, in SQL, by [`RoleBindingRepository::list_policy_lines`],
//! rather than being re-derived by whatever consumes it. Enforcement
//! itself lives in `crates/auth` (§4.1 annotates that crate
//! `auth (IdentityProvider, casbin)`); this module only owns the rows and
//! their ordering.
//!
//! **Why the ordering lives here and not in the enforcement layer.** The
//! rank of a binding is a property of the tree it is attached to, which is
//! a Postgres `ltree` fact. Re-deriving it in Rust would mean loading the
//! org tree into the authorization layer just to sort — and would give two
//! places that could disagree about which binding is more specific. One
//! `ORDER BY` is the whole mechanism.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, OrgId, Result};
use sqlx::PgPool;
use std::fmt;
use uuid::Uuid;

/// The role ladder `ARCHITECTURE.md` §4.4a names (`Owner`, `Maintainer`,
/// `Developer`, ...), plus `Reader` for the read-only case §4.4a's own
/// example describes ("a contractor's team gets read-only at the division
/// level").
///
/// **What each role may actually do is deliberately *not* defined here** —
/// that mapping is authorization policy and lives in `auth::authz::Action`,
/// on the far side of the `auth -> metadata` edge. This crate stores and
/// orders bindings; it does not decide what they permit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    Reader,
    Developer,
    Maintainer,
    Owner,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Reader => "reader",
            Role::Developer => "developer",
            Role::Maintainer => "maintainer",
            Role::Owner => "owner",
        }
    }

    /// Parses the stored/wire form. Kept as an inherent method rather than
    /// `FromStr` so the error is `common::Error::InvalidInput` (the one
    /// error shape every trait in §3.4 returns) instead of a bespoke type.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "reader" => Ok(Role::Reader),
            "developer" => Ok(Role::Developer),
            "maintainer" => Ok(Role::Maintainer),
            "owner" => Ok(Role::Owner),
            other => Err(Error::InvalidInput(format!(
                "unknown role {other:?} (expected one of: reader, developer, maintainer, owner)"
            ))),
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether a binding grants or refuses its role's actions.
///
/// `Deny` exists so a more specific node can override an inherited grant
/// (§4.4a: "a binding at a subgroup overrides one inherited from a parent
/// group") *without* deleting the ancestor binding that other subtrees
/// still rely on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    Allow,
    Deny,
}

impl Effect {
    pub fn as_str(&self) -> &'static str {
        match self {
            Effect::Allow => "allow",
            Effect::Deny => "deny",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "allow" => Ok(Effect::Allow),
            "deny" => Ok(Effect::Deny),
            other => Err(Error::InvalidInput(format!("unknown effect {other:?} (expected `allow` or `deny`)"))),
        }
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One stored `ORG_ROLE_BINDING` row, joined with its org node's
/// materialized `ltree` path (the path is what resolution matches against,
/// so returning the row without it would force every caller into a second
/// lookup).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleBinding {
    pub id: Uuid,
    pub org_id: OrgId,
    /// The org node's materialized `ltree` path, e.g. `acme.platform`.
    pub org_path: String,
    pub subject: String,
    pub role: Role,
    pub effect: Effect,
    pub created_at: DateTime<Utc>,
}

/// A binding flattened into the shape a policy engine consumes: no ids, no
/// timestamps, just "who, where, what, allow-or-deny".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyLine {
    pub subject: String,
    /// The `ltree` path of the node the binding is attached to. A binding
    /// applies to this node and every node whose path has it as a
    /// label-boundary prefix.
    pub org_path: String,
    pub role: Role,
    pub effect: Effect,
}

#[async_trait]
pub trait RoleBindingRepository: Send + Sync {
    /// `id` is caller-generated, same reasoning as everywhere else in this
    /// crate: the caller may need to reference the row before Postgres
    /// answers.
    async fn create_binding(
        &self,
        id: Uuid,
        org_id: OrgId,
        subject: &str,
        role: Role,
        effect: Effect,
    ) -> Result<RoleBinding>;

    /// Removes one binding by id. `NotFound` if it isn't there — a silent
    /// success would let a revocation appear to have happened when it
    /// didn't, which on this table is a security-relevant lie.
    async fn delete_binding(&self, id: Uuid) -> Result<()>;

    /// Bindings attached to exactly this node (not inherited ones) —
    /// what an admin editing a single org needs to see.
    async fn list_bindings_at(&self, org_id: OrgId) -> Result<Vec<RoleBinding>>;

    /// Every binding in the store, **most-specific-first**: deepest org
    /// node first, and within one depth, `deny` before `allow`.
    ///
    /// Both orderings are load-bearing:
    /// - *Deepest first* is most-specific-wins itself (§4.4a) — the
    ///   consumer stops at the first applicable line.
    /// - *Deny before allow at equal depth* is the deterministic,
    ///   fail-safe tiebreak for the one case the schema permits: two
    ///   different roles bound to the same subject at the same node whose
    ///   action sets overlap. Without it the winner would depend on row
    ///   insertion order, i.e. on nothing.
    async fn list_policy_lines(&self) -> Result<Vec<PolicyLine>>;
}

pub struct PostgresRoleBindingRepository {
    pool: PgPool,
}

impl PostgresRoleBindingRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// sqlx 0.9 requires query strings to be `&'static str`, so column lists are
// spelled out per query rather than composed — same note as
// `organization.rs`.

type BindingRow = (Uuid, Uuid, String, String, String, String, DateTime<Utc>);

fn row_to_binding(row: BindingRow) -> Result<RoleBinding> {
    Ok(RoleBinding {
        id: row.0,
        org_id: OrgId::new(row.1),
        org_path: row.2,
        subject: row.3,
        role: Role::parse(&row.4)?,
        effect: Effect::parse(&row.5)?,
        created_at: row.6,
    })
}

#[async_trait]
impl RoleBindingRepository for PostgresRoleBindingRepository {
    async fn create_binding(
        &self,
        id: Uuid,
        org_id: OrgId,
        subject: &str,
        role: Role,
        effect: Effect,
    ) -> Result<RoleBinding> {
        let row: BindingRow = sqlx::query_as(
            "WITH inserted AS ( \
                 INSERT INTO org_role_binding (id, org_id, subject, role, effect) \
                 VALUES ($1, $2, $3, $4, $5) \
                 RETURNING id, org_id, subject, role, effect, created_at \
             ) \
             SELECT i.id, i.org_id, o.path::text, i.subject, i.role, i.effect, i.created_at \
             FROM inserted i JOIN organization o ON o.id = i.org_id",
        )
        .bind(id)
        .bind(org_id.as_uuid())
        .bind(subject)
        .bind(role.as_str())
        .bind(effect.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_binding(row)
    }

    async fn delete_binding(&self, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM org_role_binding WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("org role binding {id}")));
        }
        Ok(())
    }

    async fn list_bindings_at(&self, org_id: OrgId) -> Result<Vec<RoleBinding>> {
        let rows: Vec<BindingRow> = sqlx::query_as(
            "SELECT b.id, b.org_id, o.path::text, b.subject, b.role, b.effect, b.created_at \
             FROM org_role_binding b JOIN organization o ON o.id = b.org_id \
             WHERE b.org_id = $1 ORDER BY b.subject, b.role",
        )
        .bind(org_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_binding).collect()
    }

    async fn list_policy_lines(&self) -> Result<Vec<PolicyLine>> {
        // `(b.effect = 'deny') DESC` puts `true` (deny) first within one
        // depth — see the trait method's doc for why that tiebreak is
        // deliberate rather than incidental. The trailing keys only make
        // the result byte-for-byte reproducible.
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT b.subject, o.path::text, b.role, b.effect \
             FROM org_role_binding b JOIN organization o ON o.id = b.org_id \
             ORDER BY nlevel(o.path) DESC, (b.effect = 'deny') DESC, o.path, b.subject, b.role",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter()
            .map(|(subject, org_path, role, effect)| {
                Ok(PolicyLine { subject, org_path, role: Role::parse(&role)?, effect: Effect::parse(&effect)? })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::organization::{OrganizationRepository, PostgresOrganizationRepository};
    use common::OrgSlug;

    fn unique_slug(prefix: &str) -> OrgSlug {
        OrgSlug::new(format!("{prefix}_{}", Uuid::new_v4().simple())).unwrap()
    }

    /// Builds `root -> mid -> leaf` and returns their ids, so the ordering
    /// tests below have a real ltree tree to rank against.
    async fn three_level_tree(orgs: &PostgresOrganizationRepository) -> (OrgId, OrgId, OrgId) {
        let root = OrgId::generate();
        orgs.create_organization(root, None, "Root", unique_slug("root")).await.unwrap();
        let mid = OrgId::generate();
        orgs.create_organization(mid, Some(root), "Mid", unique_slug("mid")).await.unwrap();
        let leaf = OrgId::generate();
        orgs.create_organization(leaf, Some(mid), "Leaf", unique_slug("leaf")).await.unwrap();
        (root, mid, leaf)
    }

    #[tokio::test]
    async fn create_then_list_bindings_at_a_node_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = PostgresRoleBindingRepository::new(pool);
        let (root, _, _) = three_level_tree(&orgs).await;

        let id = Uuid::new_v4();
        let created = bindings.create_binding(id, root, "alice", Role::Developer, Effect::Allow).await.unwrap();
        assert_eq!(created.id, id);
        assert_eq!(created.subject, "alice");
        assert_eq!(created.role, Role::Developer);
        assert_eq!(created.effect, Effect::Allow);
        assert!(!created.org_path.is_empty(), "the join should return the org's materialized ltree path");

        let listed = bindings.list_bindings_at(root).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn the_same_subject_and_role_cannot_be_bound_twice_at_one_node() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = PostgresRoleBindingRepository::new(pool);
        let (root, _, _) = three_level_tree(&orgs).await;

        bindings.create_binding(Uuid::new_v4(), root, "alice", Role::Developer, Effect::Allow).await.unwrap();
        // Same node, same subject, same role, opposite effect: the one
        // genuinely contradictory case, rejected by the schema.
        let err = bindings
            .create_binding(Uuid::new_v4(), root, "alice", Role::Developer, Effect::Deny)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a uniqueness violation, got {err:?}");
    }

    #[tokio::test]
    async fn deleting_an_unknown_binding_is_not_found_not_a_silent_success() {
        let pool = test_support::ephemeral_db_pool().await;
        let bindings = PostgresRoleBindingRepository::new(pool);

        let err = bindings.delete_binding(Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn deleting_an_org_cascades_its_bindings_away() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = PostgresRoleBindingRepository::new(pool.clone());
        let (root, _, _) = three_level_tree(&orgs).await;

        bindings.create_binding(Uuid::new_v4(), root, "alice", Role::Owner, Effect::Allow).await.unwrap();
        // No delete-org API exists (P1-4 deliberately didn't expose one),
        // so this drives the FK's ON DELETE CASCADE directly — the point
        // being that an org can never leave orphaned grants behind.
        sqlx::query("DELETE FROM organization WHERE path <@ (SELECT path FROM organization WHERE id = $1)")
            .bind(root.as_uuid())
            .execute(&pool)
            .await
            .unwrap();

        assert!(bindings.list_bindings_at(root).await.unwrap().is_empty());
    }

    /// The ordering contract the whole most-specific-wins mechanism rests
    /// on. Deliberately inserts in the *reverse* of the expected order, so
    /// a query that dropped its `ORDER BY` would return rows in insertion
    /// order and fail loudly instead of coincidentally passing.
    #[tokio::test]
    async fn policy_lines_come_back_deepest_first_then_deny_before_allow() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = PostgresRoleBindingRepository::new(pool);
        let (root, mid, leaf) = three_level_tree(&orgs).await;

        // Insert shallowest-first, allow-before-deny — the opposite of what
        // `list_policy_lines` must return.
        bindings.create_binding(Uuid::new_v4(), root, "alice", Role::Reader, Effect::Allow).await.unwrap();
        bindings.create_binding(Uuid::new_v4(), mid, "alice", Role::Developer, Effect::Allow).await.unwrap();
        bindings.create_binding(Uuid::new_v4(), leaf, "alice", Role::Owner, Effect::Allow).await.unwrap();
        bindings.create_binding(Uuid::new_v4(), leaf, "alice", Role::Reader, Effect::Deny).await.unwrap();

        let leaf_path = orgs.get_organization(leaf).await.unwrap().path;
        let mid_path = orgs.get_organization(mid).await.unwrap().path;
        let root_path = orgs.get_organization(root).await.unwrap().path;

        // `list_policy_lines` is deliberately **global** (it feeds a whole
        // in-memory policy set, not one request), and `ephemeral_db_pool`
        // gives one database per *test binary*, not per test — so other
        // tests' trees are legitimately in this result. Narrow to this
        // test's own tree; filtering preserves relative order, so the
        // ordering assertion below is unaffected.
        let lines = bindings.list_policy_lines().await.unwrap();
        let shape: Vec<(&str, Role, Effect)> = lines
            .iter()
            .filter(|l| l.org_path.starts_with(&root_path))
            .map(|l| (l.org_path.as_str(), l.role, l.effect))
            .collect();

        assert_eq!(
            shape,
            vec![
                // depth 3, deny first
                (leaf_path.as_str(), Role::Reader, Effect::Deny),
                (leaf_path.as_str(), Role::Owner, Effect::Allow),
                // depth 2
                (mid_path.as_str(), Role::Developer, Effect::Allow),
                // depth 1
                (root_path.as_str(), Role::Reader, Effect::Allow),
            ]
        );
    }
}
