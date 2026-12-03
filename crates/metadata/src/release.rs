//! `RELEASE`/`RELEASE_ASSET` (backlog item 8, `tasks/impr_and_errors.md`'s
//! own "Наброски" list): "Создание релизов и тегов, прикрепление
//! артефактов, артефакты также могут быть прикреплены через ci/cd
//! джобу." A release names a real tag (`apps/server::releases` creates
//! the `refs/tags/*` ref itself, mirroring `branches.rs::create_branch`'s
//! own ref-creation pattern) and freezes the commit it was cut from at
//! creation time -- GitHub's own real release semantics, not a live
//! pointer that would move were the tag ever force-moved.
//!
//! Asset upload follows `lfs.rs`'s own presign+verify discipline: a
//! `release_asset` row is created with `uploaded = false` the instant a
//! presigned PUT is handed out, and only flips true once
//! `BlobStore::stat` independently confirms the object landed at the
//! real size -- the client's own claimed size is never trusted past that
//! point (`apps/server::releases::verify_asset`). "Artifacts attached via
//! a CI/CD job" needs no separate mechanism for that reason: every route
//! here authorizes through the same PAT-bearer path every other write
//! route already uses, so a CI job with a repo-scoped token attaches an
//! asset through the exact same REST calls a human client would.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub tag_name: String,
    pub target_commit: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub prerelease: bool,
    pub author_subject: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub id: Uuid,
    pub release_id: Uuid,
    pub name: String,
    pub content_type: Option<String>,
    pub size_bytes: i64,
    pub uploaded: bool,
    pub author_subject: String,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait ReleaseRepository: Send + Sync {
    /// `tag_name` uniqueness within a repo is enforced by the table's own
    /// constraint, but `apps/server::releases` checks
    /// [`ReleaseRepository::get_by_tag`] first (matching
    /// `branches.rs::create_branch`'s own "check `list_refs` before
    /// inserting" idiom) so a duplicate reads as a clean 409, not a raw
    /// constraint-violation string.
    #[allow(clippy::too_many_arguments)]
    async fn create(
        &self,
        id: Uuid,
        repo_id: RepoId,
        tag_name: &str,
        target_commit: &str,
        title: &str,
        body: &str,
        draft: bool,
        prerelease: bool,
        author_subject: &str,
    ) -> Result<Release>;

    async fn get(&self, id: Uuid) -> Result<Release>;

    async fn get_by_tag(&self, repo_id: RepoId, tag_name: &str) -> Result<Option<Release>>;

    /// Newest first -- the same ordering `list_for_target_repo` already
    /// gives merge requests.
    async fn list_for_repo(&self, repo_id: RepoId) -> Result<Vec<Release>>;

    /// `tag_name`/`target_commit` are fixed at creation, mirroring
    /// `MergeRequestRepository::update_fields`'s own "what an MR compares
    /// is fixed" reasoning -- a release that should point elsewhere is a
    /// new release, not an edit. A `Some(_)` field replaces, `None`
    /// leaves it unchanged.
    async fn update_fields(&self, id: Uuid, title: Option<&str>, body: Option<&str>, draft: Option<bool>, prerelease: Option<bool>) -> Result<Release>;

    /// Deletes the release row and (via `ON DELETE CASCADE`) every asset
    /// row under it. Deliberately never touches the underlying
    /// `refs/tags/*` ref -- exactly like GitHub, deleting a release must
    /// never destroy real git history.
    async fn delete(&self, id: Uuid) -> Result<()>;

    /// `uploaded = false`, `size_bytes` = the caller's own claimed size
    /// -- not yet independently confirmed. See
    /// [`ReleaseRepository::mark_asset_uploaded`].
    async fn create_asset(&self, id: Uuid, release_id: Uuid, name: &str, content_type: Option<&str>, size_bytes: i64, author_subject: &str) -> Result<ReleaseAsset>;

    async fn get_asset(&self, id: Uuid) -> Result<ReleaseAsset>;

    /// Newest first.
    async fn list_assets(&self, release_id: Uuid) -> Result<Vec<ReleaseAsset>>;

    /// Flips `uploaded = true` and overwrites `size_bytes` with the real,
    /// `BlobStore::stat`-reported size -- never the client's own claim,
    /// once a real object exists to check it against (mirrors
    /// `lfs.rs::verify`'s own comment on this exact point).
    async fn mark_asset_uploaded(&self, id: Uuid, real_size_bytes: i64) -> Result<ReleaseAsset>;

    async fn delete_asset(&self, id: Uuid) -> Result<()>;
}

pub struct PostgresReleaseRepository {
    pool: PgPool,
}

impl PostgresReleaseRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type ReleaseRow = (Uuid, Uuid, String, String, String, String, bool, bool, String, DateTime<Utc>);

fn row_to_release(row: ReleaseRow) -> Release {
    let (id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at) = row;
    Release { id, repo_id: RepoId::new(repo_id), tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at }
}

type AssetRow = (Uuid, Uuid, String, Option<String>, i64, bool, String, DateTime<Utc>);

fn row_to_asset(row: AssetRow) -> ReleaseAsset {
    let (id, release_id, name, content_type, size_bytes, uploaded, author_subject, created_at) = row;
    ReleaseAsset { id, release_id, name, content_type, size_bytes, uploaded, author_subject, created_at }
}

#[async_trait]
impl ReleaseRepository for PostgresReleaseRepository {
    async fn create(
        &self,
        id: Uuid,
        repo_id: RepoId,
        tag_name: &str,
        target_commit: &str,
        title: &str,
        body: &str,
        draft: bool,
        prerelease: bool,
        author_subject: &str,
    ) -> Result<Release> {
        let query = "INSERT INTO release (id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             RETURNING id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at";
        let row: ReleaseRow = sqlx::query_as(query)
            .bind(id)
            .bind(repo_id.as_uuid())
            .bind(tag_name)
            .bind(target_commit)
            .bind(title)
            .bind(body)
            .bind(draft)
            .bind(prerelease)
            .bind(author_subject)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_release(row))
    }

    async fn get(&self, id: Uuid) -> Result<Release> {
        let query = "SELECT id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at \
             FROM release WHERE id = $1";
        let row: Option<ReleaseRow> = sqlx::query_as(query).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_release(row.ok_or_else(|| Error::NotFound(format!("release {id}")))?))
    }

    async fn get_by_tag(&self, repo_id: RepoId, tag_name: &str) -> Result<Option<Release>> {
        let query = "SELECT id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at \
             FROM release WHERE repo_id = $1 AND tag_name = $2";
        let row: Option<ReleaseRow> =
            sqlx::query_as(query).bind(repo_id.as_uuid()).bind(tag_name).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(row.map(row_to_release))
    }

    async fn list_for_repo(&self, repo_id: RepoId) -> Result<Vec<Release>> {
        let query = "SELECT id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at \
             FROM release WHERE repo_id = $1 ORDER BY created_at DESC";
        let rows: Vec<ReleaseRow> = sqlx::query_as(query).bind(repo_id.as_uuid()).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows.into_iter().map(row_to_release).collect())
    }

    async fn update_fields(&self, id: Uuid, title: Option<&str>, body: Option<&str>, draft: Option<bool>, prerelease: Option<bool>) -> Result<Release> {
        let query = "UPDATE release SET title = COALESCE($2, title), body = COALESCE($3, body), \
             draft = COALESCE($4, draft), prerelease = COALESCE($5, prerelease) \
             WHERE id = $1 \
             RETURNING id, repo_id, tag_name, target_commit, title, body, draft, prerelease, author_subject, created_at";
        let row: Option<ReleaseRow> =
            sqlx::query_as(query).bind(id).bind(title).bind(body).bind(draft).bind(prerelease).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_release(row.ok_or_else(|| Error::NotFound(format!("release {id}")))?))
    }

    async fn delete(&self, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM release WHERE id = $1").bind(id).execute(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("release {id}")));
        }
        Ok(())
    }

    async fn create_asset(&self, id: Uuid, release_id: Uuid, name: &str, content_type: Option<&str>, size_bytes: i64, author_subject: &str) -> Result<ReleaseAsset> {
        let query = "INSERT INTO release_asset (id, release_id, name, content_type, size_bytes, author_subject) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             RETURNING id, release_id, name, content_type, size_bytes, uploaded, author_subject, created_at";
        let row: AssetRow = sqlx::query_as(query)
            .bind(id)
            .bind(release_id)
            .bind(name)
            .bind(content_type)
            .bind(size_bytes)
            .bind(author_subject)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_asset(row))
    }

    async fn get_asset(&self, id: Uuid) -> Result<ReleaseAsset> {
        let query = "SELECT id, release_id, name, content_type, size_bytes, uploaded, author_subject, created_at \
             FROM release_asset WHERE id = $1";
        let row: Option<AssetRow> = sqlx::query_as(query).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_asset(row.ok_or_else(|| Error::NotFound(format!("release asset {id}")))?))
    }

    async fn list_assets(&self, release_id: Uuid) -> Result<Vec<ReleaseAsset>> {
        let query = "SELECT id, release_id, name, content_type, size_bytes, uploaded, author_subject, created_at \
             FROM release_asset WHERE release_id = $1 ORDER BY created_at DESC";
        let rows: Vec<AssetRow> = sqlx::query_as(query).bind(release_id).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows.into_iter().map(row_to_asset).collect())
    }

    async fn mark_asset_uploaded(&self, id: Uuid, real_size_bytes: i64) -> Result<ReleaseAsset> {
        let query = "UPDATE release_asset SET uploaded = true, size_bytes = $2 WHERE id = $1 \
             RETURNING id, release_id, name, content_type, size_bytes, uploaded, author_subject, created_at";
        let row: Option<AssetRow> = sqlx::query_as(query).bind(id).bind(real_size_bytes).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_asset(row.ok_or_else(|| Error::NotFound(format!("release asset {id}")))?))
    }

    async fn delete_asset(&self, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM release_asset WHERE id = $1").bind(id).execute(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("release asset {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    async fn create_then_get_round_trips_every_field() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);

        let r = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc123", "First release", "Notes here", false, false, "alice").await.unwrap();
        assert_eq!(r.tag_name, "v1.0.0");
        assert_eq!(r.target_commit, "abc123");
        assert!(!r.draft);

        let fetched = releases.get(r.id).await.unwrap();
        assert_eq!(fetched, r);
    }

    #[tokio::test]
    async fn get_by_tag_finds_an_existing_release_and_none_for_a_stranger() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc123", "Title", "", false, false, "alice").await.unwrap();

        assert!(releases.get_by_tag(repo_id, "v1.0.0").await.unwrap().is_some());
        assert!(releases.get_by_tag(repo_id, "v9.9.9").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn duplicate_tag_within_a_repo_is_rejected_by_the_unique_constraint() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc123", "Title", "", false, false, "alice").await.unwrap();

        let err = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "def456", "Title 2", "", false, false, "alice").await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn list_for_repo_is_newest_first_and_scoped_per_repo() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = make_repo(&pool).await;
        let repo_b = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        releases.create(Uuid::new_v4(), repo_a, "v1.0.0", "abc", "First", "", false, false, "alice").await.unwrap();
        let second = releases.create(Uuid::new_v4(), repo_a, "v2.0.0", "def", "Second", "", false, false, "alice").await.unwrap();
        releases.create(Uuid::new_v4(), repo_b, "v1.0.0", "ghi", "Other repo", "", false, false, "bob").await.unwrap();

        let list = releases.list_for_repo(repo_a).await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, second.id, "newest first");
    }

    #[tokio::test]
    async fn update_fields_only_touches_the_field_given() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        let r = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc", "Title", "Body", false, false, "alice").await.unwrap();

        let updated = releases.update_fields(r.id, Some("New Title"), None, None, None).await.unwrap();
        assert_eq!(updated.title, "New Title");
        assert_eq!(updated.body, "Body", "body should be unchanged when not given");

        let updated2 = releases.update_fields(r.id, None, None, Some(true), None).await.unwrap();
        assert!(updated2.draft);
        assert_eq!(updated2.title, "New Title", "title should be unchanged when not given");
    }

    #[tokio::test]
    async fn delete_removes_the_release_and_cascades_to_its_assets() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        let r = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc", "Title", "", false, false, "alice").await.unwrap();
        let asset = releases.create_asset(Uuid::new_v4(), r.id, "binary.zip", Some("application/zip"), 1024, "alice").await.unwrap();

        releases.delete(r.id).await.unwrap();

        assert!(matches!(releases.get(r.id).await.unwrap_err(), Error::NotFound(_)));
        assert!(matches!(releases.get_asset(asset.id).await.unwrap_err(), Error::NotFound(_)), "cascade should have removed the asset row too");
    }

    #[tokio::test]
    async fn delete_of_a_nonexistent_release_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let releases = PostgresReleaseRepository::new(pool);
        assert!(matches!(releases.delete(Uuid::new_v4()).await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn asset_lifecycle_starts_unuploaded_and_flips_on_verification() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        let r = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc", "Title", "", false, false, "alice").await.unwrap();

        let asset = releases.create_asset(Uuid::new_v4(), r.id, "binary.zip", Some("application/zip"), 1024, "alice").await.unwrap();
        assert!(!asset.uploaded);
        assert_eq!(asset.size_bytes, 1024, "claimed size until verified");

        let verified = releases.mark_asset_uploaded(asset.id, 1030).await.unwrap();
        assert!(verified.uploaded);
        assert_eq!(verified.size_bytes, 1030, "real stat-reported size overwrites the claimed one");
    }

    #[tokio::test]
    async fn duplicate_asset_name_within_a_release_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        let r = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc", "Title", "", false, false, "alice").await.unwrap();
        releases.create_asset(Uuid::new_v4(), r.id, "binary.zip", None, 1024, "alice").await.unwrap();

        let err = releases.create_asset(Uuid::new_v4(), r.id, "binary.zip", None, 2048, "alice").await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn list_assets_is_scoped_per_release_and_newest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        let r1 = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc", "Title", "", false, false, "alice").await.unwrap();
        let r2 = releases.create(Uuid::new_v4(), repo_id, "v2.0.0", "def", "Title 2", "", false, false, "alice").await.unwrap();
        releases.create_asset(Uuid::new_v4(), r1.id, "a.zip", None, 1, "alice").await.unwrap();
        let second = releases.create_asset(Uuid::new_v4(), r1.id, "b.zip", None, 2, "alice").await.unwrap();
        releases.create_asset(Uuid::new_v4(), r2.id, "c.zip", None, 3, "alice").await.unwrap();

        let list = releases.list_assets(r1.id).await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, second.id, "newest first");
    }

    #[tokio::test]
    async fn delete_asset_removes_just_that_one_asset() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let releases = PostgresReleaseRepository::new(pool);
        let r = releases.create(Uuid::new_v4(), repo_id, "v1.0.0", "abc", "Title", "", false, false, "alice").await.unwrap();
        let a1 = releases.create_asset(Uuid::new_v4(), r.id, "a.zip", None, 1, "alice").await.unwrap();
        let a2 = releases.create_asset(Uuid::new_v4(), r.id, "b.zip", None, 2, "alice").await.unwrap();

        releases.delete_asset(a1.id).await.unwrap();

        let remaining = releases.list_assets(r.id).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, a2.id);
    }
}
