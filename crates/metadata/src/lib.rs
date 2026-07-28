//! `MetadataRepository` — the metadata-row side of a repository
//! (`ARCHITECTURE.md` §3.4), backed by Postgres (`ARCHITECTURE.md` §5,
//! §4.4: Postgres-only per the 2026-07-27 Phase-1 decomposition decision,
//! `ltree` for the org tree, no SQLite dual-support).
//!
//! `create_repository`/`get_repository`/`resolve_path` are real — Phase 0's
//! `repos.rs` already built the create/get half of this. **PFIX-1** (Phase
//! FIX, Finding 2) split what used to be a single slug-typed `RepoId` into
//! the stable `RepoId` (the Postgres PK, `repository.id`) and the
//! human-facing `RepoPath` (`repository.path`) — `get_repository` now does
//! a real PK lookup instead of querying by a column named `slug` despite
//! taking a parameter called `id`; `resolve_path` is the new path->id
//! lookup direction the API/git-HTTP layer needs. `list_permissions` and
//! `cas_update_ref` return a clear `NotImplemented` rather than a silent
//! stand-in: no `PERMISSION` table exists before P1-4/P1-5 (org tree +
//! casbin), and no `ref` table exists at all — Phase FIX's Finding 1
//! (ref authority) is on hold pending user ratification (see
//! `tasks/phase-fix-context.md`), so this remains git's own on-disk refs as
//! the CAS boundary, unchanged from Phase 0/P1-1.

pub mod organization;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, RepoPath, Result};
use sqlx::PgPool;
use uuid::Uuid;

pub use organization::{Organization, OrganizationRepository, PostgresOrganizationRepository};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub id: RepoId,
    pub org_id: Option<Uuid>,
    pub path: RepoPath,
    pub disk_path: String,
    pub created_at: DateTime<Utc>,
}

/// A single subject/role grant on a resource. Deliberately minimal — the
/// real shape (`ORG_ROLE_BINDING`, most-specific-wins resolution over the
/// org tree, `ARCHITECTURE.md` §4.4a) is P1-4/P1-5's job. Exists only so
/// `list_permissions`'s signature has a real return type to grow into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission {
    pub subject: String,
    pub role: String,
}

#[async_trait]
pub trait MetadataRepository: Send + Sync {
    /// `id` is the caller-generated `RepoId` (`RepoId::generate()`) that
    /// already determined the on-disk directory via `RepositoryStorage`
    /// — **must** be stored verbatim as the row's PK, not left for
    /// Postgres to mint its own via a column default, or the metadata
    /// row and the actual bare-repo directory silently diverge.
    async fn create_repository(
        &self,
        id: RepoId,
        path: RepoPath,
        org_id: Option<Uuid>,
        disk_path: &str,
    ) -> Result<Repository>;
    async fn get_repository(&self, id: RepoId) -> Result<Repository>;
    /// Human-facing lookup direction: resolves the path a client addresses
    /// a repo by (§ the git-HTTP route, PFIX-2) into its stable [`RepoId`].
    /// `org_id` narrows the lookup once P1-4 populates it; `None` matches
    /// today's single global (org-less) path space.
    async fn resolve_path(&self, path: RepoPath, org_id: Option<Uuid>) -> Result<RepoId>;
    async fn list_permissions(&self, id: RepoId) -> Result<Vec<Permission>>;
    async fn cas_update_ref(&self, id: RepoId, name: &str, old: Oid, new: Oid) -> Result<()>;
}

pub struct PostgresMetadataRepository {
    pool: PgPool,
}

impl PostgresMetadataRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type RepositoryRow = (Uuid, Option<Uuid>, String, String, DateTime<Utc>);

fn row_to_repository(row: RepositoryRow) -> Result<Repository> {
    Ok(Repository {
        id: RepoId::new(row.0),
        org_id: row.1,
        path: RepoPath::new(row.2)?,
        disk_path: row.3,
        created_at: row.4,
    })
}

#[async_trait]
impl MetadataRepository for PostgresMetadataRepository {
    async fn create_repository(
        &self,
        id: RepoId,
        path: RepoPath,
        org_id: Option<Uuid>,
        disk_path: &str,
    ) -> Result<Repository> {
        let row: RepositoryRow = sqlx::query_as(
            "INSERT INTO repository (id, org_id, path, disk_path) VALUES ($1, $2, $3, $4) \
             RETURNING id, org_id, path, disk_path, created_at",
        )
        .bind(id.as_uuid())
        .bind(org_id)
        .bind(path.as_str())
        .bind(disk_path)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row)
    }

    async fn get_repository(&self, id: RepoId) -> Result<Repository> {
        let row: Option<RepositoryRow> = sqlx::query_as(
            "SELECT id, org_id, path, disk_path, created_at FROM repository WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row.ok_or_else(|| Error::NotFound(format!("repository {id}")))?)
    }

    async fn resolve_path(&self, path: RepoPath, org_id: Option<Uuid>) -> Result<RepoId> {
        let row: Option<(Uuid,)> = match org_id {
            Some(org_id) => {
                sqlx::query_as("SELECT id FROM repository WHERE org_id = $1 AND path = $2")
                    .bind(org_id)
                    .bind(path.as_str())
                    .fetch_optional(&self.pool)
                    .await
            }
            None => sqlx::query_as("SELECT id FROM repository WHERE org_id IS NULL AND path = $1")
                .bind(path.as_str())
                .fetch_optional(&self.pool)
                .await,
        }
        .map_err(|e| Error::Other(e.to_string()))?;

        row.map(|(id,)| RepoId::new(id))
            .ok_or_else(|| Error::NotFound(format!("repository {path}")))
    }

    async fn list_permissions(&self, _id: RepoId) -> Result<Vec<Permission>> {
        Err(Error::NotImplemented(
            "MetadataRepository::list_permissions — lands in P1-4/P1-5 (org tree + casbin ORG_ROLE_BINDING)",
        ))
    }

    async fn cas_update_ref(&self, _id: RepoId, _name: &str, _old: Oid, _new: Oid) -> Result<()> {
        Err(Error::NotImplemented(
            "MetadataRepository::cas_update_ref — intentionally unimplemented, not pending. \
             Refs are CAS'd by git on disk while transport rides the git binary (ARCHITECTURE.md \
             §3.3, ratified 2026-07-28); the `ref` table is a read-model mirrored by a \
             reference-transaction hook, never a write boundary, so a CAS against it would be a \
             second opinion about state git already committed. Concurrent writers are serialised \
             by the per-repo write lease instead. This method becomes meaningful only if transport \
             moves in-process (Phase 3+, §6) and we own the ref write.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_path(prefix: &str) -> RepoPath {
        RepoPath::new(format!("{prefix}-{}", Uuid::new_v4().simple())).unwrap()
    }

    #[tokio::test]
    async fn create_then_get_repository_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let path = unique_path("meta");

        let id = RepoId::generate();
        let created = repo.create_repository(id, path.clone(), None, "/data/repos/meta.git").await.unwrap();
        assert_eq!(created.id, id, "the stored id must be the caller-generated RepoId, not a DB-minted one");
        assert_eq!(created.path, path);
        assert_eq!(created.org_id, None);
        assert_eq!(created.disk_path, "/data/repos/meta.git");

        let fetched = repo.get_repository(created.id).await.unwrap();
        assert_eq!(fetched.id, created.id);
        assert_eq!(fetched.disk_path, created.disk_path);
    }

    #[tokio::test]
    async fn resolve_path_finds_the_repo_created_at_that_path() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let path = unique_path("resolvable");

        let id = RepoId::generate();
        repo.create_repository(id, path.clone(), None, "/data/repos/resolvable.git").await.unwrap();
        let resolved = repo.resolve_path(path, None).await.unwrap();
        assert_eq!(resolved, id);
    }

    #[tokio::test]
    async fn get_repository_on_unknown_id_returns_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);

        let err = repo.get_repository(RepoId::generate()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn resolve_path_on_unknown_path_returns_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);

        let err = repo.resolve_path(unique_path("missing"), None).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    /// PFIX-1's behavior-pinning test (Finding 2): uniqueness moved off a
    /// single global `slug` column to `(org_id, path)` — two different orgs
    /// (and, separately, two NULL-org repos) must not collide on the same
    /// path unless they actually share an `org_id`.
    #[tokio::test]
    async fn same_path_is_unique_per_org_not_globally() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let path = unique_path("platform");
        let org_a = Uuid::new_v4();
        let org_b = Uuid::new_v4();

        // Two distinct orgs may each own a repo at the same path.
        repo.create_repository(RepoId::generate(), path.clone(), Some(org_a), "/data/repos/a.git").await.unwrap();
        repo.create_repository(RepoId::generate(), path.clone(), Some(org_b), "/data/repos/b.git").await.unwrap();

        // The same org, same path, twice: rejected.
        let err = repo
            .create_repository(RepoId::generate(), path.clone(), Some(org_a), "/data/repos/a2.git")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a uniqueness violation, got {err:?}");

        // NULL-org (today's only case) still enforces global uniqueness.
        let global_path = unique_path("global");
        repo.create_repository(RepoId::generate(), global_path.clone(), None, "/data/repos/g.git").await.unwrap();
        let err = repo
            .create_repository(RepoId::generate(), global_path, None, "/data/repos/g2.git")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a uniqueness violation, got {err:?}");
    }

    #[tokio::test]
    async fn list_permissions_and_cas_update_ref_are_clearly_not_implemented() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let id = RepoId::generate();

        assert!(matches!(
            repo.list_permissions(id).await.unwrap_err(),
            Error::NotImplemented(_)
        ));
        let old = Oid::new("0000000000000000000000000000000000000000").unwrap();
        let new = Oid::new("1111111111111111111111111111111111111111").unwrap();
        assert!(matches!(
            repo.cas_update_ref(id, "refs/heads/main", old, new).await.unwrap_err(),
            Error::NotImplemented(_)
        ));
    }
}
