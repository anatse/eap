//! `LFS_OBJECT_META` (`ARCHITECTURE.md`'s own ERD: `REPOSITORY ||--o{
//! LFS_OBJECT_META : tracks`). NF-34 (`tasks/new_features_plan.md`
//! §3.9): the real Git LFS Batch API needs to answer "does this repo
//! already have an object with this oid" without a network round trip
//! to the object store on every single batch request, and a real
//! deployment needs a real per-repo LFS byte-count for the same
//! operational reason `ARCHITECTURE.md`'s own ERD named this a tracked
//! entity in the first place — a `BlobStore::stat` call alone would
//! answer "does the content exist" but not "which repositories own how
//! much of it."
//!
//! **Written once, by the real "verify" step, never by the batch
//! response itself.** A presigned upload (`apps/server::lfs`'s own
//! module doc) goes client → object store directly, so this server
//! process never sees the bytes and must not record a row until it has
//! independently confirmed (via a real `BlobStore::stat`) that the
//! object is actually there — recording on the batch response's own
//! "you may now upload" answer would let a caller who never finishes
//! the upload leave a phantom row behind.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsObjectMeta {
    pub repo_id: RepoId,
    pub oid: String,
    pub size: i64,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait LfsObjectMetaRepository: Send + Sync {
    /// Idempotent on `(repo_id, oid)` — a real oid is a content hash
    /// (sha256), so a caller re-verifying an object already recorded is
    /// re-confirming the same real content, not a conflict (`ON CONFLICT
    /// DO NOTHING`, matching `commit_index`'s own "a sha is a natural
    /// idempotency key" precedent).
    async fn record_object(&self, repo_id: RepoId, oid: &str, size: i64) -> Result<()>;

    /// `None` means "not recorded here" — the real, authoritative "does
    /// this content actually exist" answer is still `BlobStore::stat`;
    /// this is the fast, no-network-round-trip check the batch API's own
    /// per-object loop needs to avoid one real object-store round trip
    /// per requested oid.
    async fn get_object(&self, repo_id: RepoId, oid: &str) -> Result<Option<LfsObjectMeta>>;
}

pub struct PostgresLfsObjectMetaRepository {
    pool: PgPool,
}

impl PostgresLfsObjectMetaRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type Row = (uuid::Uuid, String, i64, DateTime<Utc>);

fn row_to_meta(row: Row) -> LfsObjectMeta {
    LfsObjectMeta { repo_id: RepoId::new(row.0), oid: row.1, size: row.2, created_at: row.3 }
}

#[async_trait]
impl LfsObjectMetaRepository for PostgresLfsObjectMetaRepository {
    async fn record_object(&self, repo_id: RepoId, oid: &str, size: i64) -> Result<()> {
        sqlx::query("INSERT INTO lfs_object_meta (repo_id, oid, size) VALUES ($1, $2, $3) ON CONFLICT (repo_id, oid) DO NOTHING")
            .bind(repo_id.as_uuid())
            .bind(oid)
            .bind(size)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to record lfs object meta: {e}")))?;
        Ok(())
    }

    async fn get_object(&self, repo_id: RepoId, oid: &str) -> Result<Option<LfsObjectMeta>> {
        let row: Option<Row> = sqlx::query_as("SELECT repo_id, oid, size, created_at FROM lfs_object_meta WHERE repo_id = $1 AND oid = $2")
            .bind(repo_id.as_uuid())
            .bind(oid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to look up lfs object meta: {e}")))?;
        Ok(row.map(row_to_meta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MetadataRepository;

    async fn a_repo(pool: &PgPool) -> RepoId {
        let repo = crate::PostgresMetadataRepository::new(pool.clone());
        let id = RepoId::generate();
        let path = common::RepoPath::new(format!("lfs-test-{}", uuid::Uuid::new_v4().simple())).unwrap();
        repo.create_repository(id, path, None, "/data/repos/lfs-test.git").await.unwrap();
        id
    }

    #[tokio::test]
    async fn record_then_get_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let lfs = PostgresLfsObjectMetaRepository::new(pool);

        let oid = "a".repeat(64);
        lfs.record_object(repo_id, &oid, 1234).await.unwrap();

        let meta = lfs.get_object(repo_id, &oid).await.unwrap().expect("just-recorded object must be found");
        assert_eq!(meta.repo_id, repo_id);
        assert_eq!(meta.oid, oid);
        assert_eq!(meta.size, 1234);
    }

    #[tokio::test]
    async fn get_object_on_an_unrecorded_oid_is_none() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let lfs = PostgresLfsObjectMetaRepository::new(pool);
        assert_eq!(lfs.get_object(repo_id, &"b".repeat(64)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn record_object_is_idempotent_on_a_repeated_real_content_hash() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let lfs = PostgresLfsObjectMetaRepository::new(pool);
        let oid = "c".repeat(64);

        lfs.record_object(repo_id, &oid, 42).await.unwrap();
        lfs.record_object(repo_id, &oid, 42).await.unwrap();

        let meta = lfs.get_object(repo_id, &oid).await.unwrap().unwrap();
        assert_eq!(meta.size, 42);
    }

    #[tokio::test]
    async fn get_object_is_scoped_to_one_repo_not_the_global_table() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = a_repo(&pool).await;
        let repo_b = a_repo(&pool).await;
        let lfs = PostgresLfsObjectMetaRepository::new(pool);
        let oid = "d".repeat(64);

        lfs.record_object(repo_a, &oid, 99).await.unwrap();

        assert!(lfs.get_object(repo_a, &oid).await.unwrap().is_some());
        assert!(
            lfs.get_object(repo_b, &oid).await.unwrap().is_none(),
            "the same real content hash recorded for repo_a must not leak into repo_b's own lookup"
        );
    }
}
