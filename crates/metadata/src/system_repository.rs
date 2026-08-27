//! `SYSTEM_REPOSITORY` (Phase 9, task 9a-1, `tasks/phase-9-context.md`
//! decisions D12/D13/D18) — the explicit engineering *composition* of a
//! System: which repositories implement it, and in what capacity.
//!
//! **This is deliberately a different relation from `repository.org_id`.**
//! `repository.org_id` is *ownership* — which org node owns the repo,
//! what drives authorization. `system_repository` is *composition* —
//! which repos a System is built from. A System may legitimately include
//! a repository owned elsewhere in the org tree (the decisive real-world
//! case: shared libraries wired in as git submodules, needing to
//! participate in several Systems at once), and one repository may
//! belong to several Systems simultaneously — something membership
//! derived from the org `ltree` cannot express, since a tree node has
//! exactly one parent. Reading this module answers "what does this
//! System consist of," never "who may administer this repository" — see
//! `apps/server/src/system_repositories.rs`'s own module doc for why
//! that distinction is also load-bearing for authorization (D18:
//! membership is a claim, not a grant).
//!
//! `system_id` is an [`OrgId`] — a System *is* an org node
//! (`organization.kind = 'SYSTEM'`, D1) rather than a second table, but
//! this module deliberately does **not** check `kind` itself (no
//! `OrganizationRepository` dependency here); that belongs to the REST
//! handler, per task 9a-1's own explicit "enforce in the handler, not a
//! database trigger" instruction.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, OrgId, RepoId, Result};
use sqlx::PgPool;

/// `system_repository.role` (D13) — `TEXT` + `CHECK` in the schema, not a
/// Postgres enum type, matching this codebase's own precedent
/// (`agent_task.status`/`agent_task.priority`, `arch_element.kind`) so
/// extending the vocabulary later is an additive migration. Scoped to
/// the *membership row*, not the repository itself: the same repository
/// can play a different part in a different System (a shared library
/// might be `Implementation` in one System and `Sdk` in another).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemRepositoryRole {
    /// D14: the System's dedicated spec repository. At most one per
    /// System — enforced by a partial unique index in `0064`, not here.
    Spec,
    Implementation,
    Infrastructure,
    Documentation,
    Test,
    Sdk,
    Other,
}

impl SystemRepositoryRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            SystemRepositoryRole::Spec => "SPEC",
            SystemRepositoryRole::Implementation => "IMPLEMENTATION",
            SystemRepositoryRole::Infrastructure => "INFRASTRUCTURE",
            SystemRepositoryRole::Documentation => "DOCUMENTATION",
            SystemRepositoryRole::Test => "TEST",
            SystemRepositoryRole::Sdk => "SDK",
            SystemRepositoryRole::Other => "OTHER",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "SPEC" => Ok(SystemRepositoryRole::Spec),
            "IMPLEMENTATION" => Ok(SystemRepositoryRole::Implementation),
            "INFRASTRUCTURE" => Ok(SystemRepositoryRole::Infrastructure),
            "DOCUMENTATION" => Ok(SystemRepositoryRole::Documentation),
            "TEST" => Ok(SystemRepositoryRole::Test),
            "SDK" => Ok(SystemRepositoryRole::Sdk),
            "OTHER" => Ok(SystemRepositoryRole::Other),
            other => Err(Error::Other(format!("unknown system_repository.role {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRepository {
    pub system_id: OrgId,
    pub repo_id: RepoId,
    pub role: SystemRepositoryRole,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait SystemRepositoryRepository: Send + Sync {
    /// Adds `repo_id` to `system_id`'s composition with `role`. `Conflict`
    /// if the pair already exists (re-adding the same repo is a distinct
    /// call, `update_role` if the caller means to change the role) or if
    /// `role` is `Spec` and this System already has one (D14's partial
    /// unique index, surfaced as a typed error rather than a raw
    /// constraint-violation string).
    async fn add(&self, system_id: OrgId, repo_id: RepoId, role: SystemRepositoryRole) -> Result<SystemRepository>;

    /// Every repository this System is composed of. Authorization
    /// filtering (D18: `Read` on each returned repository individually)
    /// is the REST handler's job, not this trait's — this returns the
    /// full, unfiltered membership, the same "trait returns facts, the
    /// handler applies the ACL" split `repos::list_repos` already uses
    /// against `list_all_repository_ids`.
    async fn list_for_system(&self, system_id: OrgId) -> Result<Vec<SystemRepository>>;

    /// Every System a given repository belongs to — the reverse
    /// direction "one repository, several Systems" (D12) needs, backed
    /// by `system_repository_repo_id_idx`.
    async fn list_for_repo(&self, repo_id: RepoId) -> Result<Vec<SystemRepository>>;

    /// Removes one membership row. `NotFound` if the pair doesn't exist.
    async fn remove(&self, system_id: OrgId, repo_id: RepoId) -> Result<()>;
}

pub struct PostgresSystemRepositoryRepository {
    pool: PgPool,
}

impl PostgresSystemRepositoryRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type Row = (uuid::Uuid, uuid::Uuid, String, DateTime<Utc>);

fn row_to_system_repository(row: Row) -> Result<SystemRepository> {
    let (system_id, repo_id, role, created_at) = row;
    Ok(SystemRepository { system_id: OrgId::new(system_id), repo_id: RepoId::new(repo_id), role: SystemRepositoryRole::parse(&role)?, created_at })
}

#[async_trait]
impl SystemRepositoryRepository for PostgresSystemRepositoryRepository {
    async fn add(&self, system_id: OrgId, repo_id: RepoId, role: SystemRepositoryRole) -> Result<SystemRepository> {
        let query = "INSERT INTO system_repository (system_id, repo_id, role) VALUES ($1, $2, $3) \
             RETURNING system_id, repo_id, role, created_at";
        let row: Row = sqlx::query_as(query)
            .bind(system_id.as_uuid())
            .bind(repo_id.as_uuid())
            .bind(role.as_str())
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_system_repository(row)
    }

    async fn list_for_system(&self, system_id: OrgId) -> Result<Vec<SystemRepository>> {
        let query = "SELECT system_id, repo_id, role, created_at FROM system_repository \
             WHERE system_id = $1 ORDER BY created_at ASC";
        let rows: Vec<Row> = sqlx::query_as(query).bind(system_id.as_uuid()).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_system_repository).collect()
    }

    async fn list_for_repo(&self, repo_id: RepoId) -> Result<Vec<SystemRepository>> {
        let query = "SELECT system_id, repo_id, role, created_at FROM system_repository \
             WHERE repo_id = $1 ORDER BY created_at ASC";
        let rows: Vec<Row> = sqlx::query_as(query).bind(repo_id.as_uuid()).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_system_repository).collect()
    }

    async fn remove(&self, system_id: OrgId, repo_id: RepoId) -> Result<()> {
        let result = sqlx::query("DELETE FROM system_repository WHERE system_id = $1 AND repo_id = $2")
            .bind(system_id.as_uuid())
            .bind(repo_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("system_repository ({system_id}, {repo_id})")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_org(pool: &PgPool, kind: &str) -> OrgId {
        let id = OrgId::generate();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, $4)")
            .bind(id.as_uuid())
            .bind(format!("org-{id}"))
            .bind(id.as_uuid().simple().to_string())
            .bind(kind)
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn make_repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("repo-{id}"))
            .bind(format!("/tmp/repo-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn add_then_list_for_system_round_trips_the_role() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_org(&pool, "SYSTEM").await;
        let repo_id = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);

        let added = systems.add(system_id, repo_id, SystemRepositoryRole::Implementation).await.unwrap();
        assert_eq!(added.role, SystemRepositoryRole::Implementation);

        let members = systems.list_for_system(system_id).await.unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].repo_id, repo_id);
        assert_eq!(members[0].role, SystemRepositoryRole::Implementation);
    }

    /// The whole point of D12: a repository owned by a completely
    /// different org subtree still joins a System's composition and is
    /// listed there. Nothing about `system_repository` looks at
    /// `repository.org_id` at all.
    #[tokio::test]
    async fn a_repository_owned_by_a_different_org_subtree_joins_and_is_listed() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_org(&pool, "SYSTEM").await;
        let unrelated_org = make_org(&pool, "ORGANIZATION").await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path, org_id) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .bind(unrelated_org.as_uuid())
            .execute(&pool)
            .await
            .unwrap();

        let systems = PostgresSystemRepositoryRepository::new(pool);
        systems.add(system_id, repo_id, SystemRepositoryRole::Sdk).await.unwrap();

        let members = systems.list_for_system(system_id).await.unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].repo_id, repo_id, "ownership elsewhere in the org tree must not block composition membership");
    }

    /// D12's other half: one repository, two Systems at once.
    #[tokio::test]
    async fn one_repository_can_belong_to_two_systems_at_once() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_a = make_org(&pool, "SYSTEM").await;
        let system_b = make_org(&pool, "SYSTEM").await;
        let repo_id = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);

        systems.add(system_a, repo_id, SystemRepositoryRole::Implementation).await.unwrap();
        systems.add(system_b, repo_id, SystemRepositoryRole::Sdk).await.unwrap();

        let memberships = systems.list_for_repo(repo_id).await.unwrap();
        assert_eq!(memberships.len(), 2);
        let system_ids: std::collections::HashSet<_> = memberships.iter().map(|m| m.system_id).collect();
        assert!(system_ids.contains(&system_a));
        assert!(system_ids.contains(&system_b));
    }

    #[tokio::test]
    async fn a_second_spec_repository_on_the_same_system_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_org(&pool, "SYSTEM").await;
        let spec_repo_1 = make_repo(&pool).await;
        let spec_repo_2 = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);

        systems.add(system_id, spec_repo_1, SystemRepositoryRole::Spec).await.unwrap();
        let err = systems.add(system_id, spec_repo_2, SystemRepositoryRole::Spec).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "got {err:?}");

        // Zero-then-one, and one-of-a-*different*-role, both stay legal --
        // only a *second* SPEC row is rejected.
        let members = systems.list_for_system(system_id).await.unwrap();
        assert_eq!(members.len(), 1, "the rejected second SPEC insert must not have landed a row");
    }

    #[tokio::test]
    async fn adding_the_same_pair_twice_is_a_conflict_not_a_second_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_org(&pool, "SYSTEM").await;
        let repo_id = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);

        systems.add(system_id, repo_id, SystemRepositoryRole::Implementation).await.unwrap();
        let err = systems.add(system_id, repo_id, SystemRepositoryRole::Test).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn remove_deletes_the_membership_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_org(&pool, "SYSTEM").await;
        let repo_id = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);
        systems.add(system_id, repo_id, SystemRepositoryRole::Implementation).await.unwrap();

        systems.remove(system_id, repo_id).await.unwrap();

        assert_eq!(systems.list_for_system(system_id).await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn remove_of_a_nonexistent_membership_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_org(&pool, "SYSTEM").await;
        let repo_id = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);

        assert!(matches!(systems.remove(system_id, repo_id).await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn removing_a_repo_from_one_system_leaves_its_other_membership_intact() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_a = make_org(&pool, "SYSTEM").await;
        let system_b = make_org(&pool, "SYSTEM").await;
        let repo_id = make_repo(&pool).await;
        let systems = PostgresSystemRepositoryRepository::new(pool);
        systems.add(system_a, repo_id, SystemRepositoryRole::Implementation).await.unwrap();
        systems.add(system_b, repo_id, SystemRepositoryRole::Sdk).await.unwrap();

        systems.remove(system_a, repo_id).await.unwrap();

        let remaining = systems.list_for_repo(repo_id).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].system_id, system_b);
    }
}
