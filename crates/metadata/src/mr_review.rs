//! `MR_REVIEW` (P2-5, `P2-T4`, `ARCHITECTURE.md` §4.4's ER sketch:
//! `MERGE_REQUEST ||--o{ MR_REVIEW : has`, `USER ||--o{ MR_REVIEW :
//! submits`). One row per (merge request, reviewer) — a reviewer's later
//! review supersedes their own earlier one (`submit_review`'s own
//! upsert), matching GitHub's real semantics: your last word on an MR is
//! the one that counts, not a growing history of every review you ever
//! left.
//!
//! **This module counts approvals; it does not gate anything.** Per this
//! task's own DoD ("required-approval-count enforcement tested ... wired
//! into P2-9's Merge Gate, not a separate enforcement path"),
//! [`required_approvals_satisfied`] is a pure function `apps/server`'s
//! future Merge Gate (P2-9) will call — nothing in this crate, and
//! nothing in P2-4's `merge_requests.rs` merge handler, refuses a merge
//! for having too few approvals.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
}

impl ReviewState {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewState::Approved => "approved",
            ReviewState::ChangesRequested => "changes_requested",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "approved" => Ok(ReviewState::Approved),
            "changes_requested" => Ok(ReviewState::ChangesRequested),
            other => Err(Error::Other(format!("unknown mr_review.state {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrReview {
    pub id: Uuid,
    pub mr_id: Uuid,
    pub reviewer_subject: String,
    pub state: ReviewState,
    pub submitted_at: DateTime<Utc>,
}

/// Whether at least `required` distinct reviewers currently hold an
/// `Approved` review — since [`MrReviewRepository::submit_review`]
/// upserts on `(mr_id, reviewer_subject)`, `reviews` (as returned by
/// `list_reviews`) already holds each reviewer's *latest* state, so this
/// is a plain count, not a "most recent per reviewer" reduction.
pub fn required_approvals_satisfied(reviews: &[MrReview], required: i32) -> bool {
    let approved = reviews.iter().filter(|r| r.state == ReviewState::Approved).count() as i32;
    approved >= required
}

#[async_trait]
pub trait MrReviewRepository: Send + Sync {
    /// `id` is caller-generated (used only if this is a genuinely new
    /// review — an upsert on `(mr_id, reviewer_subject)` keeps the
    /// existing row's own `id` on a resubmission, since it's the same
    /// review, updated).
    async fn submit_review(&self, id: Uuid, mr_id: Uuid, reviewer_subject: &str, state: ReviewState) -> Result<MrReview>;

    async fn list_reviews(&self, mr_id: Uuid) -> Result<Vec<MrReview>>;
}

pub struct PostgresMrReviewRepository {
    pool: PgPool,
}

impl PostgresMrReviewRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// sqlx 0.9 requires query strings to be `&'static str` — same note as
// every other module here.

type Row = (Uuid, Uuid, String, String, DateTime<Utc>);

fn row_to_review(row: Row) -> Result<MrReview> {
    Ok(MrReview { id: row.0, mr_id: row.1, reviewer_subject: row.2, state: ReviewState::parse(&row.3)?, submitted_at: row.4 })
}

#[async_trait]
impl MrReviewRepository for PostgresMrReviewRepository {
    async fn submit_review(&self, id: Uuid, mr_id: Uuid, reviewer_subject: &str, state: ReviewState) -> Result<MrReview> {
        // ON CONFLICT deliberately does not touch `id` -- a resubmission
        // updates the existing row's state/timestamp in place, keeping
        // its original identity, not minting a second row for the same
        // (mr, reviewer) pair (the `UNIQUE(mr_id, reviewer_subject)`
        // constraint would reject a plain INSERT here anyway).
        let row: Row = sqlx::query_as(
            "INSERT INTO mr_review (id, mr_id, reviewer_subject, state) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (mr_id, reviewer_subject) DO UPDATE SET state = EXCLUDED.state, submitted_at = now() \
             RETURNING id, mr_id, reviewer_subject, state, submitted_at",
        )
        .bind(id)
        .bind(mr_id)
        .bind(reviewer_subject)
        .bind(state.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_review(row)
    }

    async fn list_reviews(&self, mr_id: Uuid) -> Result<Vec<MrReview>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, mr_id, reviewer_subject, state, submitted_at FROM mr_review WHERE mr_id = $1 ORDER BY submitted_at",
        )
        .bind(mr_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_review).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::RepoId;

    /// A real `merge_request` row -- `mr_review.mr_id`'s FK is enforced,
    /// not decorative.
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
             VALUES ($1, $2, 'main', $2, 'feature', 'x', 'alice')",
        )
        .bind(mr_id)
        .bind(repo_id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        mr_id
    }

    #[tokio::test]
    async fn submit_then_list_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let repo = PostgresMrReviewRepository::new(pool);

        let review = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved).await.unwrap();
        assert_eq!(review.state, ReviewState::Approved);
        assert_eq!(review.reviewer_subject, "bob");

        let listed = repo.list_reviews(mr_id).await.unwrap();
        assert_eq!(listed, vec![review]);
    }

    #[tokio::test]
    async fn resubmitting_updates_the_same_row_in_place_not_a_second_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let repo = PostgresMrReviewRepository::new(pool);

        let first = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::ChangesRequested).await.unwrap();
        let second = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved).await.unwrap();

        assert_eq!(first.id, second.id, "a resubmission by the same reviewer must update the existing row, not create a new one");
        assert_eq!(second.state, ReviewState::Approved);

        let listed = repo.list_reviews(mr_id).await.unwrap();
        assert_eq!(listed.len(), 1, "only one row per (mr, reviewer) no matter how many times they re-review: {listed:?}");
        assert_eq!(listed[0].state, ReviewState::Approved, "the row should reflect the latest state, not the first");
    }

    #[tokio::test]
    async fn different_reviewers_get_independent_rows() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let repo = PostgresMrReviewRepository::new(pool);

        repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved).await.unwrap();
        repo.submit_review(Uuid::new_v4(), mr_id, "carol", ReviewState::ChangesRequested).await.unwrap();

        let listed = repo.list_reviews(mr_id).await.unwrap();
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn required_approvals_satisfied_counts_only_currently_approved_reviews() {
        let reviews = vec![
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "bob".to_string(), state: ReviewState::Approved, submitted_at: Utc::now() },
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "carol".to_string(), state: ReviewState::Approved, submitted_at: Utc::now() },
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "dave".to_string(), state: ReviewState::ChangesRequested, submitted_at: Utc::now() },
        ];

        assert!(required_approvals_satisfied(&reviews, 0));
        assert!(required_approvals_satisfied(&reviews, 2), "exactly two approvals should satisfy a minimum of two");
        assert!(!required_approvals_satisfied(&reviews, 3), "a changes-requested review must not count toward the approval total");
    }
}
