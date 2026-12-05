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
    Both,
}

impl MirrorDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            MirrorDirection::Push => "push",
            MirrorDirection::Pull => "pull",
            MirrorDirection::Both => "both",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "push" => Ok(MirrorDirection::Push),
            "pull" => Ok(MirrorDirection::Pull),
            "both" => Ok(MirrorDirection::Both),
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
    /// Pull and push bookkeeping is separate (REQ-RMR-009): a successful
    /// pull must not hide a rejected push of the same `both` mirror.
    pub last_pull_status: Option<String>,
    pub last_pull_synced_at: Option<DateTime<Utc>>,
    /// The latest pull that actually moved data (or failed); `nothing` never
    /// replaces it, so the repository list can show live health.
    pub last_pull_outcome: Option<String>,
    pub last_push_status: Option<String>,
    pub last_push_synced_at: Option<DateTime<Utc>>,
    pub last_push_outcome: Option<String>,
    /// Number of consecutive failed *pull* attempts. Persisted so a server
    /// restart cannot turn an unavailable upstream back into a hot retry
    /// loop; push retry is the durable push queue's own concern.
    pub consecutive_failures: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorSyncWork {
    pub mirror: MirrorConfig,
    pub direction: MirrorDirection,
    pub attempts: i32,
    /// Monotonic per-work-row counter: an event enqueued while a worker holds
    /// the lease bumps it, so that worker's completion clears only the work it
    /// actually pushed for.
    pub generation: i64,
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

    /// Atomically claim due pull work across scheduler replicas.
    async fn claim_due_pull_work(&self, now: DateTime<Utc>, lease_until: DateTime<Utc>, limit: i64) -> Result<Vec<MirrorSyncWork>>;

    /// Complete one claimed pull and schedule the next periodic attempt.
    async fn complete_pull_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>) -> Result<()>;

    /// Retain a failed pull as durable work with its retry time and diagnostic.
    async fn fail_pull_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>, error: &str) -> Result<()>;

    /// Record a pending pull for one mirror. A manual sync and the periodic
    /// schedule share this row, so a repeated request is the same work, not a
    /// second process beside the queue.
    async fn enqueue_pull_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>) -> Result<()>;

    /// Record a pending push for one mirror. `due_at` is coalesced with any
    /// pending (or leased) push: several repository events become one work
    /// item, and a later event never pushes the due time further out.
    async fn enqueue_push_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>) -> Result<i64>;

    /// Atomically claim due push work across scheduler replicas.
    async fn claim_due_push_work(&self, now: DateTime<Utc>, lease_until: DateTime<Utc>, limit: i64) -> Result<Vec<MirrorSyncWork>>;

    /// Clear the push work this attempt actually pushed for; a newer generation
    /// enqueued during the attempt leaves the row in place to run again.
    async fn complete_push_work(&self, mirror_id: Uuid, generation: i64) -> Result<()>;

    /// Retain a failed push as durable work with its retry time and diagnostic.
    async fn fail_push_work(&self, mirror_id: Uuid, generation: i64, due_at: DateTime<Utc>, error: &str) -> Result<()>;

    /// Every mirror config on one repository — UI-6's own real gap:
    /// `list_all_mirrors` is the scheduler's unscoped discovery query,
    /// never meant for a per-repo admin view (and never authorization-
    /// checked against a single repo). A repo can have more than one
    /// mirror config (this module's own top-of-file doc), so a status
    /// dashboard needs the real list, not just the single row `POST`
    /// happens to return at creation time.
    async fn list_mirrors_for_repo(&self, repo_id: RepoId) -> Result<Vec<MirrorConfig>>;

    /// REQ-RMR-013: every mirror config for a page of repositories in one
    /// query, so the repository list never asks the admin API once per row.
    async fn list_mirrors_for_repos(&self, repo_ids: &[RepoId]) -> Result<Vec<MirrorConfig>>;

    /// Records the outcome of the most recent sync attempt for one real
    /// direction — `status` is a short human string (`"success"`,
    /// `"nothing"`, or `"error: <message>"`), not a closed enum: this is
    /// operator-facing bookkeeping, not something any code branches on.
    /// `Both` is refused: an attempt always names what it actually ran.
    async fn record_sync_result(&self, id: Uuid, direction: MirrorDirection, status: &str, synced_at: DateTime<Utc>) -> Result<()>;

    /// NF-33's own "detach" half of "import via mirror-then-detach": once
    /// an operator is satisfied a mirrored-in repository has fully
    /// synced, this removes the pull-mirror config so the repository
    /// stops taking scheduled updates from the external remote and
    /// becomes an ordinary, independently-owned repository — the same
    /// real gap this module's own doc used to name ("delete is still
    /// real, deliberately deferred scope"). Scoped to `repo_id` in the
    /// query itself, not just checked after the fact, matching
    /// `BranchProtectionRepository::delete_rule`'s own precedent for
    /// "not deletable through a mismatched repo id."
    async fn delete_mirror(&self, repo_id: RepoId, id: Uuid) -> Result<()>;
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
type Row = (Uuid, Uuid, String, String, Option<Uuid>, Option<String>, Option<DateTime<Utc>>, Option<String>, Option<String>, Option<DateTime<Utc>>, Option<String>, i32, DateTime<Utc>);

type WorkRow = (Uuid, Uuid, String, String, Option<Uuid>, Option<String>, Option<DateTime<Utc>>, Option<String>, Option<String>, Option<DateTime<Utc>>, Option<String>, i32, DateTime<Utc>, i32, i64);

fn row_to_work(row: WorkRow, direction: MirrorDirection) -> Result<MirrorSyncWork> {
    let attempts = row.13;
    let generation = row.14;
    let config = row_to_config((row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.9, row.10, row.11, row.12))?;
    Ok(MirrorSyncWork { mirror: config, direction, attempts, generation })
}

fn row_to_config(row: Row) -> Result<MirrorConfig> {
    Ok(MirrorConfig {
        id: row.0,
        repo_id: RepoId::new(row.1),
        direction: MirrorDirection::parse(&row.2)?,
        remote_url: row.3,
        credentials_secret_id: row.4.map(SecretId::new),
        last_pull_status: row.5,
        last_pull_synced_at: row.6,
        last_pull_outcome: row.7,
        last_push_status: row.8,
        last_push_synced_at: row.9,
        last_push_outcome: row.10,
        consecutive_failures: row.11,
        created_at: row.12,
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
        let mut transaction = self.pool.begin().await.map_err(|e| Error::Other(format!("failed to begin mirror creation: {e}")))?;
        let row: Row = sqlx::query_as(
            "INSERT INTO mirror_config (id, repo_id, direction, remote_url, credentials_secret_id) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING id, repo_id, direction, remote_url, credentials_secret_id, last_pull_status, last_pull_synced_at, last_pull_outcome, last_push_status, last_push_synced_at, last_push_outcome, consecutive_failures, created_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(direction.as_str())
        .bind(remote_url)
        .bind(credentials_secret_id.map(|s| s.as_uuid()))
        .fetch_one(&mut *transaction)
        .await
        .map_err(|e| Error::Other(format!("failed to create mirror config: {e}")))?;
        if direction != MirrorDirection::Push {
            sqlx::query(
                "INSERT INTO mirror_sync_work (mirror_id, direction, due_at) VALUES ($1, 'pull', NOW()) ON CONFLICT (mirror_id, direction) DO NOTHING",
            )
            .bind(id)
            .execute(&mut *transaction)
            .await
            .map_err(|e| Error::Other(format!("failed to enqueue initial mirror pull: {e}")))?;
        }
        // REQ-RMR-010: a new push/both mirror must send the refs it already has,
        // not wait for the next repository event.
        if direction != MirrorDirection::Pull {
            sqlx::query(
                "INSERT INTO mirror_sync_work (mirror_id, direction, due_at, generation) VALUES ($1, 'push', NOW(), 1) \
                 ON CONFLICT (mirror_id, direction) DO UPDATE SET \
                   due_at = LEAST(mirror_sync_work.due_at, EXCLUDED.due_at), \
                   generation = mirror_sync_work.generation + 1",
            )
            .bind(id)
            .execute(&mut *transaction)
            .await
            .map_err(|e| Error::Other(format!("failed to enqueue initial mirror push: {e}")))?;
        }
        transaction.commit().await.map_err(|e| Error::Other(format!("failed to commit mirror creation: {e}")))?;
        row_to_config(row)
    }

    async fn list_all_mirrors(&self) -> Result<Vec<MirrorConfig>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, direction, remote_url, credentials_secret_id, last_pull_status, last_pull_synced_at, last_pull_outcome, last_push_status, last_push_synced_at, last_push_outcome, consecutive_failures, created_at \
             FROM mirror_config ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list mirror configs: {e}")))?;
        rows.into_iter().map(row_to_config).collect()
    }

    async fn claim_due_pull_work(&self, now: DateTime<Utc>, lease_until: DateTime<Utc>, limit: i64) -> Result<Vec<MirrorSyncWork>> {
        let rows: Vec<WorkRow> = sqlx::query_as(
            "WITH due AS ( \
                 SELECT mirror_id FROM mirror_sync_work \
                 WHERE direction = 'pull' AND due_at <= $1 AND (lease_until IS NULL OR lease_until <= $1) \
                 ORDER BY due_at, mirror_id FOR UPDATE SKIP LOCKED LIMIT $2 \
             ) \
             UPDATE mirror_sync_work work SET lease_until = $3, attempts = work.attempts + 1 \
             FROM due JOIN mirror_config mirror ON mirror.id = due.mirror_id \
             WHERE work.mirror_id = due.mirror_id AND work.direction = 'pull' \
             RETURNING mirror.id, mirror.repo_id, mirror.direction, mirror.remote_url, mirror.credentials_secret_id, \
                       mirror.last_pull_status, mirror.last_pull_synced_at, mirror.last_pull_outcome, mirror.last_push_status, mirror.last_push_synced_at, mirror.last_push_outcome, mirror.consecutive_failures, mirror.created_at, work.attempts, work.generation",
        )
        .bind(now)
        .bind(limit)
        .bind(lease_until)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to claim due mirror pull work: {e}")))?;
        rows.into_iter().map(|row| row_to_work(row, MirrorDirection::Pull)).collect()
    }

    async fn complete_pull_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>) -> Result<()> {
        sqlx::query(
            "UPDATE mirror_sync_work SET due_at = $1, lease_until = NULL, attempts = 0, last_error = NULL \
             WHERE mirror_id = $2 AND direction = 'pull'",
        )
        .bind(due_at)
        .bind(mirror_id)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to complete mirror pull work: {e}")))?;
        Ok(())
    }

    async fn fail_pull_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>, error: &str) -> Result<()> {
        sqlx::query(
            "UPDATE mirror_sync_work SET due_at = $1, lease_until = NULL, last_error = $2 \
             WHERE mirror_id = $3 AND direction = 'pull'",
        )
        .bind(due_at)
        .bind(error)
        .bind(mirror_id)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to retain failed mirror pull work: {e}")))?;
        Ok(())
    }

    async fn enqueue_pull_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>) -> Result<()> {
        sqlx::query(
            "INSERT INTO mirror_sync_work (mirror_id, direction, due_at) VALUES ($1, 'pull', $2) \
             ON CONFLICT (mirror_id, direction) DO UPDATE SET \
               due_at = LEAST(mirror_sync_work.due_at, EXCLUDED.due_at), \
               last_error = NULL",
        )
        .bind(mirror_id)
        .bind(due_at)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue mirror pull work: {e}")))?;
        Ok(())
    }

    async fn enqueue_push_work(&self, mirror_id: Uuid, due_at: DateTime<Utc>) -> Result<i64> {
        let generation: i64 = sqlx::query_scalar(
            "INSERT INTO mirror_sync_work (mirror_id, direction, due_at, generation) VALUES ($1, 'push', $2, 1) \
             ON CONFLICT (mirror_id, direction) DO UPDATE SET \
               due_at = LEAST(mirror_sync_work.due_at, EXCLUDED.due_at), \
               generation = mirror_sync_work.generation + 1 \
             RETURNING generation",
        )
        .bind(mirror_id)
        .bind(due_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue mirror push work: {e}")))?;
        Ok(generation)
    }

    async fn claim_due_push_work(&self, now: DateTime<Utc>, lease_until: DateTime<Utc>, limit: i64) -> Result<Vec<MirrorSyncWork>> {
        let rows: Vec<WorkRow> = sqlx::query_as(
            "WITH due AS ( \
                 SELECT mirror_id FROM mirror_sync_work \
                 WHERE direction = 'push' AND due_at <= $1 AND (lease_until IS NULL OR lease_until <= $1) \
                 ORDER BY due_at, mirror_id FOR UPDATE SKIP LOCKED LIMIT $2 \
             ) \
             UPDATE mirror_sync_work work SET lease_until = $3, attempts = work.attempts + 1 \
             FROM due JOIN mirror_config mirror ON mirror.id = due.mirror_id \
             WHERE work.mirror_id = due.mirror_id AND work.direction = 'push' \
             RETURNING mirror.id, mirror.repo_id, mirror.direction, mirror.remote_url, mirror.credentials_secret_id, \
                       mirror.last_pull_status, mirror.last_pull_synced_at, mirror.last_pull_outcome, mirror.last_push_status, mirror.last_push_synced_at, mirror.last_push_outcome, mirror.consecutive_failures, mirror.created_at, work.attempts, work.generation",
        )
        .bind(now)
        .bind(limit)
        .bind(lease_until)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to claim due mirror push work: {e}")))?;
        rows.into_iter().map(|row| row_to_work(row, MirrorDirection::Push)).collect()
    }

    async fn complete_push_work(&self, mirror_id: Uuid, generation: i64) -> Result<()> {
        // A newer event arrived while this attempt ran: release the lease so the
        // newer generation is claimable at once, but keep its work row.
        sqlx::query(
            "UPDATE mirror_sync_work SET lease_until = NULL \
             WHERE mirror_id = $1 AND direction = 'push' AND generation <> $2",
        )
        .bind(mirror_id)
        .bind(generation)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to release mirror push work lease: {e}")))?;
        sqlx::query(
            "DELETE FROM mirror_sync_work \
             WHERE mirror_id = $1 AND direction = 'push' AND generation = $2",
        )
        .bind(mirror_id)
        .bind(generation)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to complete mirror push work: {e}")))?;
        Ok(())
    }

    async fn fail_push_work(&self, mirror_id: Uuid, generation: i64, due_at: DateTime<Utc>, error: &str) -> Result<()> {
        sqlx::query(
            "UPDATE mirror_sync_work SET \
                 due_at = CASE WHEN generation = $2 THEN $3 ELSE due_at END, \
                 lease_until = NULL, last_error = $4 \
             WHERE mirror_id = $1 AND direction = 'push'",
        )
        .bind(mirror_id)
        .bind(generation)
        .bind(due_at)
        .bind(error)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to retain failed mirror push work: {e}")))?;
        Ok(())
    }

    async fn list_mirrors_for_repo(&self, repo_id: RepoId) -> Result<Vec<MirrorConfig>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, direction, remote_url, credentials_secret_id, last_pull_status, last_pull_synced_at, last_pull_outcome, last_push_status, last_push_synced_at, last_push_outcome, consecutive_failures, created_at \
             FROM mirror_config WHERE repo_id = $1 ORDER BY id",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list mirror configs for repo {repo_id}: {e}")))?;
        rows.into_iter().map(row_to_config).collect()
    }

    async fn list_mirrors_for_repos(&self, repo_ids: &[RepoId]) -> Result<Vec<MirrorConfig>> {
        if repo_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = repo_ids.iter().map(|repo_id| repo_id.as_uuid()).collect();
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, direction, remote_url, credentials_secret_id, last_pull_status, last_pull_synced_at, last_pull_outcome, last_push_status, last_push_synced_at, last_push_outcome, consecutive_failures, created_at \
             FROM mirror_config WHERE repo_id = ANY($1) ORDER BY repo_id, id",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list mirror configs for {} repositories: {e}", repo_ids.len())))?;
        rows.into_iter().map(row_to_config).collect()
    }

    async fn record_sync_result(&self, id: Uuid, direction: MirrorDirection, status: &str, synced_at: DateTime<Utc>) -> Result<()> {
        let direction = match direction {
            MirrorDirection::Pull => "pull",
            MirrorDirection::Push => "push",
            MirrorDirection::Both => return Err(Error::InvalidInput("a sync attempt must name the direction it actually ran, not `both`".to_owned())),
        };
        let result = sqlx::query(
            "UPDATE mirror_config \
             SET last_pull_status = CASE WHEN $1 = 'pull' THEN $2 ELSE last_pull_status END, \
                 last_pull_synced_at = CASE WHEN $1 = 'pull' THEN $3 ELSE last_pull_synced_at END, \
                 last_pull_outcome = CASE WHEN $1 = 'pull' AND $2 <> 'nothing' THEN $2 ELSE last_pull_outcome END, \
                 last_push_status = CASE WHEN $1 = 'push' THEN $2 ELSE last_push_status END, \
                 last_push_synced_at = CASE WHEN $1 = 'push' THEN $3 ELSE last_push_synced_at END, \
                 last_push_outcome = CASE WHEN $1 = 'push' AND $2 <> 'nothing' THEN $2 ELSE last_push_outcome END, \
                 consecutive_failures = CASE \
                     WHEN $1 = 'pull' AND $2 LIKE 'error:%' THEN LEAST(consecutive_failures + 1, 31) \
                     WHEN $1 = 'pull' THEN 0 \
                     ELSE consecutive_failures END \
             WHERE id = $4",
        )
            .bind(direction)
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

    async fn delete_mirror(&self, repo_id: RepoId, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM mirror_config WHERE repo_id = $1 AND id = $2")
            .bind(repo_id.as_uuid())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to delete mirror config: {e}")))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("mirror config {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MetadataRepository;
    use chrono::Duration;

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
        assert_eq!(created.last_pull_status, None, "a freshly created mirror has never synced");
        assert_eq!(created.last_pull_synced_at, None);
        assert_eq!(created.last_push_status, None);
        assert_eq!(created.last_push_synced_at, None);
        assert_eq!(created.consecutive_failures, 0);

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
    async fn record_sync_result_updates_the_pull_status_and_timestamp() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/upstream.git", None).await.unwrap();

        let synced_at = Utc::now();
        mirrors.record_sync_result(id, MirrorDirection::Pull, "success", synced_at).await.unwrap();

        let all = mirrors.list_all_mirrors().await.unwrap();
        let updated = all.iter().find(|m| m.id == id).unwrap();
        assert_eq!(updated.last_pull_status.as_deref(), Some("success"));
        assert!(updated.last_pull_synced_at.is_some());
        assert_eq!(updated.last_push_status, None, "a pull attempt must not invent push bookkeeping");
        assert_eq!(updated.consecutive_failures, 0);
    }

    /// REQ-RMR-009: the whole point of the split is that one direction's
    /// outcome survives the other direction's later attempt.
    #[tokio::test]
    async fn pull_and_push_statuses_do_not_overwrite_each_other() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Both, "https://example.invalid/upstream.git", None).await.unwrap();

        mirrors.record_sync_result(id, MirrorDirection::Pull, "success", Utc::now()).await.unwrap();
        mirrors.record_sync_result(id, MirrorDirection::Push, "error: non-fast-forward", Utc::now()).await.unwrap();

        let all = mirrors.list_all_mirrors().await.unwrap();
        let updated = all.iter().find(|m| m.id == id).unwrap();
        assert_eq!(updated.last_pull_status.as_deref(), Some("success"), "a failed push must not erase a successful pull");
        assert_eq!(updated.last_push_status.as_deref(), Some("error: non-fast-forward"));
        assert!(updated.last_pull_synced_at.is_some());
        assert!(updated.last_push_synced_at.is_some());
        assert_eq!(updated.consecutive_failures, 0, "push retry is the durable push queue's concern, not the pull backoff counter");
    }

    #[tokio::test]
    async fn record_sync_result_refuses_the_both_direction() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Both, "https://example.invalid/upstream.git", None).await.unwrap();
        let err = mirrors.record_sync_result(id, MirrorDirection::Both, "success", Utc::now()).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "an attempt must name what it actually ran");
    }

    #[tokio::test]
    async fn record_sync_result_persists_failures_and_success_resets_them() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors
            .create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/upstream.git", None)
            .await
            .unwrap();

        mirrors.record_sync_result(id, MirrorDirection::Pull, "error: upstream unavailable", Utc::now()).await.unwrap();
        let failed = mirrors.list_all_mirrors().await.unwrap();
        assert_eq!(failed.iter().find(|mirror| mirror.id == id).unwrap().consecutive_failures, 1);

        mirrors.record_sync_result(id, MirrorDirection::Pull, "success", Utc::now()).await.unwrap();
        let recovered = mirrors.list_all_mirrors().await.unwrap();
        assert_eq!(recovered.iter().find(|mirror| mirror.id == id).unwrap().consecutive_failures, 0);
    }

    #[tokio::test]
    async fn record_sync_result_on_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let err = mirrors.record_sync_result(Uuid::new_v4(), MirrorDirection::Pull, "success", Utc::now()).await.unwrap_err();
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

    #[tokio::test]
    async fn delete_mirror_removes_it_from_the_real_list() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/upstream.git", None).await.unwrap();

        mirrors.delete_mirror(repo_id, id).await.unwrap();

        let remaining = mirrors.list_mirrors_for_repo(repo_id).await.unwrap();
        assert!(remaining.is_empty(), "the deleted mirror must be gone from its own repo's list");
    }

    #[tokio::test]
    async fn delete_mirror_on_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let err = mirrors.delete_mirror(repo_id, Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn delete_mirror_through_a_mismatched_repo_id_is_refused() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = a_repo(&pool).await;
        let repo_b = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_a, MirrorDirection::Pull, "https://example.invalid/upstream.git", None).await.unwrap();

        // repo_b's own admin must not be able to delete repo_a's mirror
        // just by guessing its id -- same "not reachable through a
        // mismatched repo id" property this codebase checks everywhere
        // else a resource is scoped to a repo.
        let err = mirrors.delete_mirror(repo_b, id).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));

        let still_there = mirrors.list_mirrors_for_repo(repo_a).await.unwrap();
        assert_eq!(still_there.len(), 1, "the mismatched-repo delete attempt must not have removed it");
    }

    #[tokio::test]
    async fn durable_pull_work_is_claimed_once_and_retried_after_backoff() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/upstream.git", None).await.unwrap();

        let now = Utc::now() + chrono::Duration::seconds(1);
        sqlx::query("UPDATE mirror_sync_work SET due_at = $1 WHERE mirror_id <> $2 AND direction = 'pull'")
            .bind(now + chrono::Duration::days(1))
            .bind(id)
            .execute(&mirrors.pool)
            .await
            .unwrap();

        let lease_until = now + chrono::Duration::minutes(5);
        let (left_claim, right_claim) = tokio::join!(
            mirrors.claim_due_pull_work(now, lease_until, 8),
            mirrors.claim_due_pull_work(now, lease_until, 8),
        );
        let mut claimed = left_claim.unwrap();
        claimed.extend(right_claim.unwrap());
        assert_eq!(claimed.len(), 1, "two concurrent workers must never claim the same durable work");
        assert_eq!(claimed[0].mirror.id, id);
        assert_eq!(claimed[0].direction, MirrorDirection::Pull);
        assert_eq!(claimed[0].attempts, 1);

        let duplicate_claim = mirrors.claim_due_pull_work(now, lease_until, 8).await.unwrap();
        assert!(duplicate_claim.is_empty(), "a live work lease must keep another worker from claiming the same item");

        let retry_at = now + chrono::Duration::seconds(30);
        mirrors.fail_pull_work(id, retry_at, "remote unavailable").await.unwrap();
        let before_retry = mirrors.claim_due_pull_work(now + chrono::Duration::seconds(2), now + chrono::Duration::minutes(5), 8).await.unwrap();
        assert!(before_retry.is_empty(), "failed work must remain durable but not become due before its backoff");

        let retried = mirrors.claim_due_pull_work(retry_at + chrono::Duration::seconds(1), retry_at + chrono::Duration::minutes(5), 8).await.unwrap();
        assert_eq!(retried.len(), 1);
        assert_eq!(retried[0].attempts, 2);

        let next_run = retry_at + chrono::Duration::minutes(5);
        mirrors.complete_pull_work(id, next_run).await.unwrap();
        let before_next_run = mirrors.claim_due_pull_work(retry_at + chrono::Duration::seconds(2), next_run, 8).await.unwrap();
        assert!(before_next_run.is_empty(), "success schedules the next periodic run");
    }

    async fn work_rows(pool: &PgPool, mirror_id: Uuid) -> Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>, i32, Option<String>, i64)> {
        sqlx::query_as(
            "SELECT direction, due_at, lease_until, attempts, last_error, generation \
             FROM mirror_sync_work WHERE mirror_id = $1 ORDER BY direction",
        )
        .bind(mirror_id)
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// REQ-RMR-010: creating a push mirror sends what the repository already has,
    /// and pull-only mirrors do not grow a push row.
    #[tokio::test]
    async fn creating_a_push_or_both_mirror_enqueues_initial_push_work() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool.clone());

        let pull_id = Uuid::new_v4();
        mirrors.create_mirror(pull_id, repo_id, MirrorDirection::Pull, "https://example.invalid/pull.git", None).await.unwrap();
        let pull_work = work_rows(&pool, pull_id).await;
        assert_eq!(pull_work.len(), 1, "a pull mirror has only pull work");
        assert_eq!(pull_work[0].0, "pull");

        let push_id = Uuid::new_v4();
        mirrors.create_mirror(push_id, repo_id, MirrorDirection::Push, "https://example.invalid/push.git", None).await.unwrap();
        let push_work = work_rows(&pool, push_id).await;
        assert_eq!(push_work.len(), 1, "a push mirror is enqueued without waiting for an event");
        assert_eq!(push_work[0].0, "push");
        assert!(push_work[0].1 <= Utc::now(), "the initial push is due at once");

        let both_id = Uuid::new_v4();
        mirrors.create_mirror(both_id, repo_id, MirrorDirection::Both, "https://example.invalid/both.git", None).await.unwrap();
        let both_work = work_rows(&pool, both_id).await;
        assert_eq!(both_work.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), vec!["pull", "push"]);
    }

    /// Several repository events for one mirror are one durable push; a newer
    /// event never pushes the due time out, and a completion clears only the
    /// generation it actually pushed for.
    #[tokio::test]
    async fn push_events_coalesce_and_a_newer_generation_survives_completion() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool.clone());
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Push, "https://example.invalid/push.git", None).await.unwrap();
        // The initial work from creation is already one row.
        let now = Utc::now();
        let first = mirrors.enqueue_push_work(id, now + Duration::minutes(1)).await.unwrap();
        let second = mirrors.enqueue_push_work(id, now).await.unwrap();
        assert_eq!(second, first + 1, "each event bumps the generation");
        let work = work_rows(&pool, id).await;
        assert_eq!(work.len(), 1, "two events are one push work row");
        assert!(work[0].1 <= now, "the earlier due time wins");

        let claimed = mirrors.claim_due_push_work(now, now + Duration::minutes(5), 8).await.unwrap();
        let claim = claimed.iter().find(|item| item.mirror.id == id).expect("the due push is claimed");
        assert_eq!(claim.direction, MirrorDirection::Push);
        assert_eq!(claim.generation, second);
        assert_eq!(claim.attempts, 1);

        // An event arrives while that push is leased: it must not be lost by the
        // completion of the older generation.
        let newer = mirrors.enqueue_push_work(id, Utc::now()).await.unwrap();
        assert!(newer > claim.generation);
        mirrors.complete_push_work(id, claim.generation).await.unwrap();
        let remaining = work_rows(&pool, id).await;
        assert_eq!(remaining.len(), 1, "the newer event keeps the work row alive");
        assert_eq!(remaining[0].5, newer);
        assert!(remaining[0].2.is_none(), "the lease is released");

        let reclaimed = mirrors.claim_due_push_work(Utc::now() + Duration::minutes(10), Utc::now() + Duration::minutes(15), 8).await.unwrap();
        let next = reclaimed.iter().find(|item| item.mirror.id == id).expect("the newer generation is claimed");
        mirrors.complete_push_work(id, next.generation).await.unwrap();
        assert!(work_rows(&pool, id).await.is_empty(), "the last generation clears the row");
    }

    #[tokio::test]
    async fn failed_push_work_is_retained_with_its_retry_time_and_diagnostic() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool.clone());
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Push, "https://example.invalid/push.git", None).await.unwrap();
        let now = Utc::now();
        let claimed = mirrors.claim_due_push_work(now, now + Duration::minutes(5), 8).await.unwrap();
        let claim = claimed.iter().find(|item| item.mirror.id == id).unwrap();
        let retry_at = now + Duration::minutes(1);
        mirrors.fail_push_work(id, claim.generation, retry_at, "upstream unavailable").await.unwrap();
        let work = work_rows(&pool, id).await;
        assert_eq!(work.len(), 1, "a failed push is not lost");
        assert!((work[0].1 - retry_at).num_milliseconds().abs() < 1000, "the retry time is the failed attempt's backoff: {}", work[0].1);
        assert!(work[0].2.is_none());
        assert_eq!(work[0].3, 1, "the attempt count drives the backoff");
        assert_eq!(work[0].4.as_deref(), Some("upstream unavailable"));
    }
    /// REQ-RMR-011: a manual pull and the scheduled pull share one work row;
    /// the earlier due time wins and a repeat click cannot create a second row.
    #[tokio::test]
    async fn manual_pull_work_coalesces_into_one_due_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool.clone());
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/pull.git", None).await.unwrap();
        let now = Utc::now();
        mirrors.enqueue_pull_work(id, now + Duration::minutes(1)).await.unwrap();
        mirrors.enqueue_pull_work(id, now).await.unwrap();
        let work = work_rows(&pool, id).await;
        assert_eq!(work.len(), 1, "two manual requests are one queue row");
        assert!(work[0].1 <= now, "the earlier due time wins");
        let claimed = mirrors.claim_due_pull_work(now, now + Duration::minutes(5), 8).await.unwrap();
        assert_eq!(claimed.iter().filter(|item| item.mirror.id == id).count(), 1);
    }

    /// REQ-RMR-013: the repository list resolves every visible mirror in one
    /// bulk call, scoped to the ids it asked for.
    #[tokio::test]
    async fn list_mirrors_for_repos_is_one_bulk_query_scoped_to_the_page() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = a_repo(&pool).await;
        let repo_b = a_repo(&pool).await;
        let repo_c = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool.clone());
        let a_id = Uuid::new_v4();
        let b_id = Uuid::new_v4();
        mirrors.create_mirror(a_id, repo_a, MirrorDirection::Pull, "https://example.invalid/a.git", None).await.unwrap();
        mirrors.create_mirror(b_id, repo_b, MirrorDirection::Push, "https://example.invalid/b.git", None).await.unwrap();

        let page = mirrors.list_mirrors_for_repos(&[repo_a, repo_b, repo_c]).await.unwrap();
        assert_eq!(page.iter().filter(|mirror| mirror.repo_id == repo_a || mirror.repo_id == repo_b).count(), 2);
        assert!(page.iter().all(|mirror| mirror.repo_id == repo_a || mirror.repo_id == repo_b), "the query is scoped to the page");
        assert!(mirrors.list_mirrors_for_repos(&[]).await.unwrap().is_empty());
    }

    /// REQ-RMR-013: a quiet pull is recorded as `nothing` but does not erase
    /// the last real outcome the repository list shows as live health.
    #[tokio::test]
    async fn a_nothing_attempt_keeps_the_live_outcome() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = a_repo(&pool).await;
        let mirrors = PostgresMirrorRepository::new(pool);
        let id = Uuid::new_v4();
        mirrors.create_mirror(id, repo_id, MirrorDirection::Pull, "https://example.invalid/pull.git", None).await.unwrap();
        mirrors.record_sync_result(id, MirrorDirection::Pull, "success", Utc::now()).await.unwrap();
        mirrors.record_sync_result(id, MirrorDirection::Pull, "nothing", Utc::now()).await.unwrap();
        let mirror = mirrors.list_all_mirrors().await.unwrap().into_iter().find(|mirror| mirror.id == id).unwrap();
        assert_eq!(mirror.last_pull_status.as_deref(), Some("nothing"), "the latest attempt is still literal");
        assert_eq!(mirror.last_pull_outcome.as_deref(), Some("success"), "the live outcome survives a no-op pull");
    }

}
