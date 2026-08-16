//! `MIRROR_CONFIG` (P3-7, `P3-T7`, `ARCHITECTURE.md` §4.7 — "scheduled
//! push/pull mirrors to and from external Git remotes"). A repository can
//! have more than one mirror config (`REPOSITORY ||--o{ MIRROR_CONFIG :
//! has`), so this is its own row, not columns on `repository`.
//!
//! This crate only owns the config and its last-sync bookkeeping —
//! actually running a mirror (claiming the lease, calling
//! `GitBackend::fetch_from_remote`, publishing the resulting ref updates)
//! is `apps/server::mirror_scheduler`'s job, the same split
//! `branch_protection.rs`'s own doc describes between "rules" (this
//! crate) and "enforcement" (`apps/server`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result, SecretId};
use sqlx::PgPool;
use uuid::Uuid;

/// `Pull` is driven by `apps/server::mirror_scheduler`'s periodic sweep;
/// `Push` is driven by `apps/server::push_mirror_indexer`'s own
/// `RepositoryUpdated`-triggered consumer (Phase 5, P5-3 — closing the
/// gap this doc used to name as real future scope, `ARCHITECTURE.md`
/// §4.7's own "a different trigger shape, not just this same scheduler
/// pointed the other way").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorDirection {
    Push,
    Pull,
}

impl MirrorDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            MirrorDirection::Push => "push",
            MirrorDirection::Pull => "pull",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "push" => Ok(MirrorDirection::Push),
            "pull" => Ok(MirrorDirection::Pull),
            other => Err(Error::Other(format!("unknown mirror_config.direction {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorConfig {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub direction: MirrorDirection,
    pub remote_url: String,
    /// `None` means an anonymous remote (no credentials needed) —
    /// resolved through `SecretStore` at use time by the scheduler, never
    /// held here.
    pub credentials_secret_id: Option<SecretId>,
    pub last_sync_status: Option<String>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait MirrorRepository: Send + Sync {
    /// `id` is caller-generated, same reasoning as `RoleBindingRepository`/
    /// `BranchProtectionRepository`: the caller may need to reference the
    /// row before Postgres answers.
    async fn create_mirror(
        &self,
        id: Uuid,
        repo_id: RepoId,
        direction: MirrorDirection,
        remote_url: &str,
        credentials_secret_id: Option<SecretId>,
    ) -> Result<MirrorConfig>;

    /// Every mirror config this platform knows about — the scheduler's own
    /// discovery query, same "deliberately unpaginated for this phase"
    /// scope limit `MetadataRepository::list_all_repository_ids` already
    /// takes (`crates/metadata/src/lib.rs`'s own doc).
    async fn list_all_mirrors(&self) -> Result<Vec<MirrorConfig>>;

    /// Every mirror config on one repository — UI-6's own real gap:
    /// `list_all_mirrors` is the scheduler's unscoped discovery query,
    /// never meant for a per-repo admin view (and never authorization-
    /// checked against a single repo). A repo can have more than one
    /// mirror config (this module's own top-of-file doc), so a status
    /// dashboard needs the real list, not just the single row `POST`
    /// happens to return at creation time.
    async fn list_mirrors_for_repo(&self, repo_id: RepoId) -> Result<Vec<MirrorConfig>>;

    /// Records the outcome of the most recent sync attempt — `status` is a
    /// short human string (`"success"`, or `"error: <message>"`), not a
    /// closed enum: this is operator-facing bookkeeping, not something any
    /// code branches on.
    async fn record_sync_result(&self, id: Uuid, status: &str, synced_at: DateTime<Utc>) -> Result<()>;
}

pub struct PostgresMirrorRepository {
    pool: PgPool,
}

impl PostgresMirrorRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// sqlx 0.9 requires query strings to be `&'static str`, so column lists
// are spelled out per query rather than composed — same note as
// `branch_protection.rs`/`role_binding.rs`.
type Row = (Uuid, Uuid, String, String, Option<Uuid>, Option<String>, Option<DateTime<Utc>>, DateTime<Utc>);

fn row_to_config(row: Row) -> Result<MirrorConfig> {
    Ok(MirrorConfig {
        id: row.0,
        repo_id: RepoId::new(row.1),
        direction: MirrorDirection::parse(&row.2)?,
        remote_url: row.3,
        credentials_secret_id: row.4.map(SecretId::new),
        last_sync_status: row.5,
        last_synced_at: row.6,
        created_at: row.7,
    })
}

#[async_trait]
impl MirrorRepository for PostgresMirrorRepository {
    async fn create_mirror(
        &self,
        id: Uuid,
        repo_id: RepoId,
        direction: MirrorDirection,
        remote_url: &str,
        credentials_secret_id: Option<SecretId>,
    ) -> Result<MirrorConfig> {
        let row: Row = sqlx::query_as(
            "INSERT INTO mirror_config (id, repo_id, direction, remote_url, credentials_secret_id) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING id, repo_id, direction, remote_url, credentials_secret_id, last_sync_status, last_synced_at, created_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(direction.as_str())
        .bind(remote_url)
        .bind(credentials_secret_id.map(|s| s.as_uuid()))
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to create mirror config: {e}")))?;
        row_to_config(row)
    }

    async fn list_all_mirrors(&self) -> Result<Vec<MirrorConfig>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, direction, remote_url, credentials_secret_id, last_sync_status, last_synced_at, created_at \
             FROM mirror_config ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list mirror configs: {e}")))?;
        rows.into_iter().map(row_to_config).collect()
    }

    async fn list_mirrors_for_repo(&self, repo_id: RepoId) -> Result<Vec<MirrorConfig>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, direction, remote_url, credentials_secret_id, last_sync_status, last_synced_at, created_at \
             FROM mirror_config WHERE repo_id = $1 ORDER BY id",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list mirror configs for repo {repo_id}: {e}")))?;
        rows.into_iter().map(row_to_config).collect()
    }

    async fn record_sync_result(&self, id: Uuid, status: &str, synced_at: DateTime<Utc>) -> Result<()> {
        let result = sqlx::query("UPDATE mirror_config SET last_sync_status = $1, last_synced_at = $2 WHERE id = $3")
            .bind(status)
            .bind(synced_at)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to record mirror sync result: {e}")))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("no mirror config {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MetadataRepository;

    async fn a_repo(pool: &PgPool) -> RepoId {
        let repo = crate::PostgresMetadataRepository::new(pool.clone());
        let id = RepoId::generate();
        let path = common::RepoPath::new(format!("mirror-test-{}", Uuid::new_v4().simple())).unwrap();
        repo.create_repository(id, path, None, "/data/repos/mirror-test.git").await.unwrap();
        id
    }

    #[tokio::test]
    async fn create_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);

        let id = Uuid::new_v4();
        let created = mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/upstream.git", None).await.unwrap();
        assert_eq!(created.id, id);
        assert_eq!(created.repo_id, repo_id);
        assert_eq!(created.direction, MirrorDirection::Pull);
        assert_eq!(created.remote_url, "https://example.invalid/upstream.git");
        assert_eq!(created.credentials_secret_id, None);
        assert_eq!(created.last_sync_status, None, "a freshly created mirror has never synced");
        assert_eq!(created.last_synced_at, None);

        let all = mirrors.list_all_mirrors().await.unwrap();
        assert!(all.iter().any(|m| m.id == id), "list_all_mirrors must include a just-created mirror");
    }

    #[tokio::test]
    async fn create_stores_a_real_credentials_secret_id() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);

        let secret_id = SecretId::new(Uuid::new_v4());
        let created = mirrors
            .create_mirror(Uuid::new_v4(), repo_id, MirrorDirection::Pull, "https://example.invalid/private.git", Some(secret_id))
            .await
            .unwrap();
        assert_eq!(created.credentials_secret_id, Some(secret_id));
    }

    #[tokio::test]
    async fn record_sync_result_updates_status_and_timestamp() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/upstream.git", None).await.unwrap();

        let synced_at = Utc::now();
        mirrors.record_sync_result(id, "success", synced_at).await.unwrap();

        let all = mirrors.list_all_mirrors().await.unwrap();
        let updated = all.iter().find(|m| m.id == id).unwrap();
        assert_eq!(updated.last_sync_status.as_deref(), Some("success"));
        assert!(updated.last_synced_at.is_some());
    }

    #[tokio::test]
    async fn record_sync_result_on_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let err = mirrors.record_sync_result(Uuid::new_v4(), "success", Utc::now()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn list_mirrors_for_repo_is_scoped_to_one_repo_not_the_global_list() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = a_repo(&pool).await;
        let repo_b = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);

        let a_mirror = mirrors.create_mirror(Uuid::new_v4(), repo_a, MirrorDirection::Pull, "https://example.invalid/a.git", None).await.unwrap();
        let _b_mirror = mirrors.create_mirror(Uuid::new_v4(), repo_b, MirrorDirection::Pull, "https://example.invalid/b.git", None).await.unwrap();

        let for_a = mirrors.list_mirrors_for_repo(repo_a).await.unwrap();
        assert_eq!(for_a.len(), 1, "repo_b's own mirror must not leak into repo_a's list");
        assert_eq!(for_a[0].id, a_mirror.id);
    }
}
