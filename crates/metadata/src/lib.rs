//! `MetadataRepository` — the metadata-row side of a repository
//! (`ARCHITECTURE.md` §3.4), backed by Postgres (`ARCHITECTURE.md` §5,
//! §4.4: Postgres-only per the 2026-07-27 Phase-1 decomposition decision,
//! `ltree` for the org tree, no SQLite dual-support).
//!
//! `create_repository`/`get_repository` are real — Phase 0's `repos.rs`
//! already built exactly this (a bare INSERT and, implicitly via the
//! UNIQUE slug constraint, a lookup path). `list_permissions` and
//! `cas_update_ref` return a clear `NotImplemented` rather than a silent
//! stand-in: no `PERMISSION` table exists before P1-4/P1-5 (org tree +
//! casbin), and no `ref` table exists at all — Phase 0's actual push path
//! never built one (git's own on-disk refs are the CAS boundary today);
//! see `tasks/phase-1-context.md`'s P1-1 entry for why that diverges from
//! `DELIVERY_PLAN.md`'s original P0-T3c wording.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub id: Uuid,
    pub slug: RepoId,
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
    async fn create_repository(&self, slug: RepoId, disk_path: &str) -> Result<Repository>;
    async fn get_repository(&self, id: RepoId) -> Result<Repository>;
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

type RepositoryRow = (Uuid, String, String, DateTime<Utc>);

fn row_to_repository(row: RepositoryRow) -> Result<Repository> {
    Ok(Repository {
        id: row.0,
        slug: RepoId::new(row.1)?,
        disk_path: row.2,
        created_at: row.3,
    })
}

#[async_trait]
impl MetadataRepository for PostgresMetadataRepository {
    async fn create_repository(&self, slug: RepoId, disk_path: &str) -> Result<Repository> {
        let row: RepositoryRow = sqlx::query_as(
            "INSERT INTO repository (slug, disk_path) VALUES ($1, $2) \
             RETURNING id, slug, disk_path, created_at",
        )
        .bind(slug.as_str())
        .bind(disk_path)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row)
    }

    async fn get_repository(&self, id: RepoId) -> Result<Repository> {
        let row: Option<RepositoryRow> = sqlx::query_as(
            "SELECT id, slug, disk_path, created_at FROM repository WHERE slug = $1",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row.ok_or_else(|| Error::NotFound(format!("repository {id}")))?)
    }

    async fn list_permissions(&self, _id: RepoId) -> Result<Vec<Permission>> {
        Err(Error::NotImplemented(
            "MetadataRepository::list_permissions — lands in P1-4/P1-5 (org tree + casbin ORG_ROLE_BINDING)",
        ))
    }

    async fn cas_update_ref(&self, _id: RepoId, _name: &str, _old: Oid, _new: Oid) -> Result<()> {
        Err(Error::NotImplemented(
            "MetadataRepository::cas_update_ref — no ref table exists yet; git's own on-disk refs \
             are the CAS boundary today (see tasks/phase-1-context.md's P1-1 entry)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_then_get_repository_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let slug = RepoId::new(format!("meta-{}", Uuid::new_v4().simple())).unwrap();

        let created = repo.create_repository(slug.clone(), "/data/repos/meta.git").await.unwrap();
        assert_eq!(created.slug, slug);
        assert_eq!(created.disk_path, "/data/repos/meta.git");

        let fetched = repo.get_repository(slug).await.unwrap();
        assert_eq!(fetched.id, created.id);
        assert_eq!(fetched.disk_path, created.disk_path);
    }

    #[tokio::test]
    async fn get_repository_on_unknown_slug_returns_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let slug = RepoId::new(format!("missing-{}", Uuid::new_v4().simple())).unwrap();

        let err = repo.get_repository(slug).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn list_permissions_and_cas_update_ref_are_clearly_not_implemented() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let slug = RepoId::new("whatever").unwrap();

        assert!(matches!(
            repo.list_permissions(slug.clone()).await.unwrap_err(),
            Error::NotImplemented(_)
        ));
        let old = Oid::new("0000000000000000000000000000000000000000").unwrap();
        let new = Oid::new("1111111111111111111111111111111111111111").unwrap();
        assert!(matches!(
            repo.cas_update_ref(slug, "refs/heads/main", old, new).await.unwrap_err(),
            Error::NotImplemented(_)
        ));
    }
}
