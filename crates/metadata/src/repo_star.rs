//! `REPO_STAR` (backlog item 2, `tasks/impr_and_errors.md`'s own
//! "Наброски" list — a GitVerse-style "about this repository" sidebar).
//! One row per (repository, subject) that starred it — GitHub/GitVerse's
//! own "favorite" concept, purely social bookkeeping with no bearing on
//! authorization (starring a repo grants no standing on it).
//!
//! `star`/`unstar` are both idempotent by construction (`PRIMARY KEY
//! (repo_id, subject)` — an `INSERT ... ON CONFLICT DO NOTHING`/plain
//! `DELETE`, never an error on a repeat call), matching the real-world
//! semantics of a toggle button a caller might click twice in a row.

use async_trait::async_trait;
use common::{RepoId, Result};
use sqlx::PgPool;

#[async_trait]
pub trait RepoStarRepository: Send + Sync {
    /// Idempotent: starring an already-starred repo is a silent no-op,
    /// not a conflict.
    async fn star(&self, repo_id: RepoId, subject: &str) -> Result<()>;

    /// Idempotent: unstarring a never-starred repo is a silent no-op.
    async fn unstar(&self, repo_id: RepoId, subject: &str) -> Result<()>;

    /// Whether `subject` has starred `repo_id` — the per-viewer half of
    /// the sidebar's star button state.
    async fn is_starred(&self, repo_id: RepoId, subject: &str) -> Result<bool>;

    /// The real total star count — the sidebar's own displayed number.
    async fn count_stars(&self, repo_id: RepoId) -> Result<i64>;
}

pub struct PostgresRepoStarRepository {
    pool: PgPool,
}

impl PostgresRepoStarRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl RepoStarRepository for PostgresRepoStarRepository {
    async fn star(&self, repo_id: RepoId, subject: &str) -> Result<()> {
        sqlx::query("INSERT INTO repo_star (repo_id, subject) VALUES ($1, $2) ON CONFLICT (repo_id, subject) DO NOTHING")
            .bind(repo_id.as_uuid())
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn unstar(&self, repo_id: RepoId, subject: &str) -> Result<()> {
        sqlx::query("DELETE FROM repo_star WHERE repo_id = $1 AND subject = $2")
            .bind(repo_id.as_uuid())
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn is_starred(&self, repo_id: RepoId, subject: &str) -> Result<bool> {
        let (exists,): (bool,) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM repo_star WHERE repo_id = $1 AND subject = $2)")
            .bind(repo_id.as_uuid())
            .bind(subject)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(exists)
    }

    async fn count_stars(&self, repo_id: RepoId) -> Result<i64> {
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM repo_star WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(count)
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
    async fn starring_then_unstarring_round_trips_the_count_and_per_viewer_state() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let stars = PostgresRepoStarRepository::new(pool);

        assert_eq!(stars.count_stars(repo_id).await.unwrap(), 0);
        assert!(!stars.is_starred(repo_id, "alice").await.unwrap());

        stars.star(repo_id, "alice").await.unwrap();
        assert_eq!(stars.count_stars(repo_id).await.unwrap(), 1);
        assert!(stars.is_starred(repo_id, "alice").await.unwrap());
        assert!(!stars.is_starred(repo_id, "bob").await.unwrap(), "starring is per-subject, not global");

        stars.unstar(repo_id, "alice").await.unwrap();
        assert_eq!(stars.count_stars(repo_id).await.unwrap(), 0);
        assert!(!stars.is_starred(repo_id, "alice").await.unwrap());
    }

    #[tokio::test]
    async fn starring_twice_is_idempotent_not_an_error_or_a_second_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let stars = PostgresRepoStarRepository::new(pool);

        stars.star(repo_id, "alice").await.unwrap();
        stars.star(repo_id, "alice").await.unwrap();
        assert_eq!(stars.count_stars(repo_id).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn unstarring_a_never_starred_repo_is_a_silent_no_op() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let stars = PostgresRepoStarRepository::new(pool);

        stars.unstar(repo_id, "alice").await.unwrap();
        assert_eq!(stars.count_stars(repo_id).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn multiple_subjects_each_count_toward_the_same_repos_star_count() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let stars = PostgresRepoStarRepository::new(pool);

        stars.star(repo_id, "alice").await.unwrap();
        stars.star(repo_id, "bob").await.unwrap();
        assert_eq!(stars.count_stars(repo_id).await.unwrap(), 2);
    }
}
