//! `MR_REQUESTED_REVIEWER` (backlog item 4, `tasks/impove_05_09.md`):
//! "MR дать возможность добавлять и видеть список пользователей от
//! которых ожидается ревью и кто уже отревьювил" -- the "expected"
//! half of that ask. [`mr_review`] already answers "who has *actually*
//! reviewed"; this module is the separate, distinct "who is *expected*
//! to" list a merge request's own detail view merges the two against
//! (a requested reviewer with no matching `mr_review` row is still
//! pending; the two lists are never the same rows).
//!
//! Seeded from backlog item 3's own `repo_default_reviewer` list when a
//! merge request is opened (`apps/server::merge_requests::
//! create_merge_request`) — this module itself knows nothing about that
//! seeding, the same "settings vs. consumption" split those two
//! backlog items were already scoped along.
//!
//! One row per (merge request, subject) — the same idempotent
//! add/remove-by-row shape `repo_default_reviewer`/`repo_star` already
//! established, not an array column racing a concurrent edit.

use async_trait::async_trait;
use common::Result;
use sqlx::PgPool;
use uuid::Uuid;

#[async_trait]
pub trait MrRequestedReviewerRepository: Send + Sync {
    /// Idempotent: requesting an already-requested subject is a silent
    /// no-op, not a conflict -- same posture `repo_default_reviewer::add`
    /// already has for its own identical shape.
    async fn add(&self, mr_id: Uuid, subject: &str) -> Result<()>;

    /// Idempotent: un-requesting a never-requested subject is a silent
    /// no-op.
    async fn remove(&self, mr_id: Uuid, subject: &str) -> Result<()>;

    /// Every requested reviewer for `mr_id`, oldest-requested first.
    async fn list(&self, mr_id: Uuid) -> Result<Vec<String>>;
}

pub struct PostgresMrRequestedReviewerRepository {
    pool: PgPool,
}

impl PostgresMrRequestedReviewerRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl MrRequestedReviewerRepository for PostgresMrRequestedReviewerRepository {
    async fn add(&self, mr_id: Uuid, subject: &str) -> Result<()> {
        sqlx::query("INSERT INTO mr_requested_reviewer (mr_id, subject) VALUES ($1, $2) ON CONFLICT (mr_id, subject) DO NOTHING")
            .bind(mr_id)
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn remove(&self, mr_id: Uuid, subject: &str) -> Result<()> {
        sqlx::query("DELETE FROM mr_requested_reviewer WHERE mr_id = $1 AND subject = $2")
            .bind(mr_id)
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn list(&self, mr_id: Uuid) -> Result<Vec<String>> {
        let subjects: Vec<String> = sqlx::query_scalar("SELECT subject FROM mr_requested_reviewer WHERE mr_id = $1 ORDER BY requested_at")
            .bind(mr_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
        Ok(subjects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::RepoId;

    async fn make_mr(pool: &PgPool) -> Uuid {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        let mr_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) \
             VALUES ($1, $2, 'main', $2, 'feature', 'Title', 'alice')",
        )
        .bind(mr_id)
        .bind(repo_id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        mr_id
    }

    #[tokio::test]
    async fn adding_then_removing_round_trips_the_list() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let reviewers = PostgresMrRequestedReviewerRepository::new(pool);

        assert_eq!(reviewers.list(mr_id).await.unwrap(), Vec::<String>::new());

        reviewers.add(mr_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(mr_id).await.unwrap(), vec!["alice".to_string()]);

        reviewers.remove(mr_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(mr_id).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn adding_twice_is_idempotent_not_an_error_or_a_second_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let reviewers = PostgresMrRequestedReviewerRepository::new(pool);

        reviewers.add(mr_id, "alice").await.unwrap();
        reviewers.add(mr_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(mr_id).await.unwrap(), vec!["alice".to_string()]);
    }

    #[tokio::test]
    async fn removing_a_never_requested_subject_is_a_silent_no_op() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let reviewers = PostgresMrRequestedReviewerRepository::new(pool);

        reviewers.remove(mr_id, "alice").await.unwrap();
        assert_eq!(reviewers.list(mr_id).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn list_is_oldest_requested_first_and_scoped_to_its_own_mr() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let other_mr_id = make_mr(&pool).await;
        let reviewers = PostgresMrRequestedReviewerRepository::new(pool);

        reviewers.add(mr_id, "alice").await.unwrap();
        reviewers.add(mr_id, "bob").await.unwrap();
        reviewers.add(other_mr_id, "carol").await.unwrap();

        assert_eq!(reviewers.list(mr_id).await.unwrap(), vec!["alice".to_string(), "bob".to_string()]);
        assert_eq!(reviewers.list(other_mr_id).await.unwrap(), vec!["carol".to_string()]);
    }
}
