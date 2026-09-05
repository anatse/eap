//! `REPO_DEFAULT_REVIEWER` (backlog item 3, `tasks/impove_05_09.md`):
//! "В настройках MR для репозитория дать возможность настроить
//! дефолтных ревьюверов" -- GitLab's own "default merge request
//! reviewers" concept, a flat repo-scoped list of subjects
//! auto-suggested as reviewers on every new merge request against this
//! repo (`merge_requests.rs::create_merge_request` seeds backlog item
//! 4's own per-MR requested-reviewer list from exactly this, once that
//! item builds it -- this module is the settings half alone).
//!
//! One row per (repository, subject) -- the same idempotent
//! add/remove-by-row shape `repo_star.rs` already established, not an
//! array column on some other settings row: adding or removing one
//! reviewer is a single-row insert/delete, never a read-modify-write of
//! a whole array racing a concurrent edit.

use async_trait::async_trait;
use common::{RepoId, Result};
use sqlx::PgPool;

#[async_trait]
pub trait RepoDefaultReviewerRepository: Send + Sync {
    /// Idempotent: adding an already-listed subject is a silent no-op,
    /// not a conflict -- same posture `repo_star::star` already has for
    /// its own identical `(repo_id, subject)` shape.
    async fn add(&self, repo_id: RepoId, subject: &str) -> Result<()>;

    /// Idempotent: removing a never-listed subject is a silent no-op.
    async fn remove(&self, repo_id: RepoId, subject: &str) -> Result<()>;

    /// Every default reviewer for `repo_id`, oldest-added first (a
    /// stable, predictable order for a short list a human reads top to
    /// bottom -- not "most recently added first," which would reorder
    /// the whole list every time someone adds one more name).
    async fn list(&self, repo_id: RepoId) -> Result<Vec<String>>;
}

pub struct PostgresRepoDefaultReviewerRepository {
    pool: PgPool,
}

impl PostgresRepoDefaultReviewerRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl RepoDefaultReviewerRepository for PostgresRepoDefaultReviewerRepository {
    async fn add(&self, repo_id: RepoId, subject: &str) -> Result<()> {
        sqlx::query("INSERT INTO repo_default_reviewer (repo_id, subject) VALUES ($1, $2) ON CONFLICT (repo_id, subject) DO NOTHING")
            .bind(repo_id.as_uuid())
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn remove(&self, repo_id: RepoId, subject: &str) -> Result<()> {
        sqlx::query("DELETE FROM repo_default_reviewer WHERE repo_id = $1 AND subject = $2")
            .bind(repo_id.as_uuid())
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn list(&self, repo_id: RepoId) -> Result<Vec<String>> {
        let subjects: Vec<String> = sqlx::query_scalar("SELECT subject FROM repo_default_reviewer WHERE repo_id = $1 ORDER BY created_at")
            .bind(repo_id.as_uuid())
            .fetch_all(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(subjects)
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
    async fn adding_then_removing_round_trips_the_list() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let reviewers = PostgresRepoDefaultReviewerRepository::new(pool);

        assert_eq!(reviewers.list(repo_id).await.unwrap(), Vec::<String>::new());

        reviewers.add(repo_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(repo_id).await.unwrap(), vec!["alice".to_string()]);

        reviewers.remove(repo_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(repo_id).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn adding_twice_is_idempotent_not_an_error_or_a_second_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let reviewers = PostgresRepoDefaultReviewerRepository::new(pool);

        reviewers.add(repo_id, "alice").await.unwrap();
        reviewers.add(repo_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(repo_id).await.unwrap(), vec!["alice".to_string()]);
    }

    #[tokio::test]
    async fn removing_a_never_added_subject_is_a_silent_no_op() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let reviewers = PostgresRepoDefaultReviewerRepository::new(pool);

        reviewers.remove(repo_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(repo_id).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn list_is_oldest_added_first_and_scoped_to_its_own_repo() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let other_repo_id = make_repo(&pool).await;
        let reviewers = PostgresRepoDefaultReviewerRepository::new(pool);

        reviewers.add(repo_id, "alice").await.unwrap();
        reviewers.add(repo_id, "bob").await.unwrap();
        reviewers.add(other_repo_id, "carol").await.unwrap();

        assert_eq!(reviewers.list(repo_id).await.unwrap(), vec!["alice".to_string(), "bob".to_string()]);
        assert_eq!(reviewers.list(other_repo_id).await.unwrap(), vec!["carol".to_string()]);
    }
}
