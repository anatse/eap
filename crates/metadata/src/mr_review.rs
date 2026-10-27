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

use crate::evidence;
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

/// NF-41 (`tasks/new_features_plan.md` §5.3's own gate note: "ship the
/// conservative schema now regardless of the policy answer"). Mirrors
/// `auth::pat::TokenKind`'s own two values, deliberately *not* that same
/// type reused — `crates/metadata` cannot depend on `crates/auth` (the
/// reverse of the one real dependency direction between them today), so
/// this is its own small enum with the identical vocabulary, recorded
/// independently at review-submission time by whichever caller already
/// knows its own token kind.
///
/// **Recorded, not yet enforced.** Nothing in this module (in particular
/// [`required_approvals_satisfied`], deliberately untouched by this
/// change) treats an `Agent` review any differently from a `Human` one
/// yet — the real "does an agent's review count as approval" policy
/// question stays open, gated on a product-owner decision this schema
/// change does not make on anyone's behalf. What this closes is the
/// narrower, real gap: once that decision lands, no migration blocks
/// building the actual enforcement, because the data it needs already
/// exists and has been recorded since this column shipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAuthorKind {
    Human,
    Agent,
}

impl ReviewAuthorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReviewAuthorKind::Human => "human",
            ReviewAuthorKind::Agent => "agent",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "human" => Ok(ReviewAuthorKind::Human),
            "agent" => Ok(ReviewAuthorKind::Agent),
            other => Err(Error::Other(format!("unknown mr_review.author_kind {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrReview {
    pub id: Uuid,
    pub mr_id: Uuid,
    pub reviewer_subject: String,
    pub state: ReviewState,
    pub author_kind: ReviewAuthorKind,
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

/// NF-41/§5.3's real enforcement, once the product-owner answer landed:
/// "configurable per repository" — `branch_protection.required_human_approvals`
/// (default `0`) is that per-repo knob. At `0` this is vacuously
/// satisfied regardless of any review's `author_kind`, i.e. an agent
/// review counts fully toward [`required_approvals_satisfied`] exactly
/// as before (today's actual behavior, since nothing has ever minted an
/// `Agent`-kind review over REST — `NF-41`'s own note). A repo that
/// wants a real human in the loop raises this above `0`, and then only
/// `Human`-kind approvals count toward it, independent of (and in
/// addition to) the plain `required_approvals` total.
pub fn required_human_approvals_satisfied(reviews: &[MrReview], required_human: i32) -> bool {
    let human_approved = reviews.iter().filter(|r| r.state == ReviewState::Approved && r.author_kind == ReviewAuthorKind::Human).count() as i32;
    human_approved >= required_human
}

#[async_trait]
pub trait MrReviewRepository: Send + Sync {
    /// `id` is caller-generated (used only if this is a genuinely new
    /// review — an upsert on `(mr_id, reviewer_subject)` keeps the
    /// existing row's own `id` on a resubmission, since it's the same
    /// review, updated). `author_kind` (NF-41) is likewise overwritten on
    /// a resubmission, same as `state` — a reviewer's *current* token
    /// kind describes their current review, not whatever kind their
    /// first-ever review happened to carry.
    ///
    /// `head_sha` is the commit that is the merge request's head at the moment of the decision (evidence-producers
    /// REQ-EVP-002). When it is given, the decision is also written as a `review.submitted` statement about that commit,
    /// in the same transaction. The statement is appended on every call, although the review row above is replaced: the
    /// earlier decisions of the same reviewer, on this head or another, stay as they were. `None` writes no statement.
    async fn submit_review(&self, id: Uuid, mr_id: Uuid, reviewer_subject: &str, state: ReviewState, author_kind: ReviewAuthorKind, head_sha: Option<&str>) -> Result<MrReview>;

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

type Row = (Uuid, Uuid, String, String, DateTime<Utc>, String);

fn row_to_review(row: Row) -> Result<MrReview> {
    Ok(MrReview { id: row.0, mr_id: row.1, reviewer_subject: row.2, state: ReviewState::parse(&row.3)?, submitted_at: row.4, author_kind: ReviewAuthorKind::parse(&row.5)? })
}

#[async_trait]
impl MrReviewRepository for PostgresMrReviewRepository {
    async fn submit_review(&self, id: Uuid, mr_id: Uuid, reviewer_subject: &str, state: ReviewState, author_kind: ReviewAuthorKind, head_sha: Option<&str>) -> Result<MrReview> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        // ON CONFLICT deliberately does not touch `id` -- a resubmission
        // updates the existing row's state/timestamp in place, keeping
        // its original identity, not minting a second row for the same
        // (mr, reviewer) pair (the `UNIQUE(mr_id, reviewer_subject)`
        // constraint would reject a plain INSERT here anyway).
        let row: Row = sqlx::query_as(
            "INSERT INTO mr_review (id, mr_id, reviewer_subject, state, author_kind) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (mr_id, reviewer_subject) DO UPDATE SET state = EXCLUDED.state, author_kind = EXCLUDED.author_kind, submitted_at = now() \
             RETURNING id, mr_id, reviewer_subject, state, submitted_at, author_kind",
        )
        .bind(id)
        .bind(mr_id)
        .bind(reviewer_subject)
        .bind(state.as_str())
        .bind(author_kind.as_str())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        let review = row_to_review(row)?;

        if let Some(head_sha) = head_sha {
            // The commit lives in the source repository of the merge request, and the statement is about the commit.
            let source_repo: Uuid = sqlx::query_scalar("SELECT source_repo_id FROM merge_request WHERE id = $1").bind(mr_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            let repo_id = common::RepoId::new(source_repo);
            let (repository_change_id, agent_task_id) = evidence::links_of_commit(&mut *tx, repo_id, head_sha).await?;
            evidence::record(
                &mut *tx,
                &evidence::NewEvidence {
                    repo_id,
                    subject_kind: evidence::SubjectKind::Commit,
                    subject_ref: head_sha.to_string(),
                    predicate_type: "review.submitted".to_string(),
                    predicate: serde_json::json!({ "state": review.state.as_str(), "author_kind": review.author_kind.as_str(), "reviewer": reviewer_subject, "mr_id": mr_id }),
                    produced_by_kind: match author_kind {
                        ReviewAuthorKind::Human => evidence::ProducerKind::Human,
                        ReviewAuthorKind::Agent => evidence::ProducerKind::Execution,
                    },
                    produced_by_id: reviewer_subject.to_string(),
                    repository_change_id,
                    agent_task_id,
                },
            )
            .await?;
        }

        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(review)
    }

    async fn list_reviews(&self, mr_id: Uuid) -> Result<Vec<MrReview>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, mr_id, reviewer_subject, state, submitted_at, author_kind FROM mr_review WHERE mr_id = $1 ORDER BY submitted_at",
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

        let review = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved, ReviewAuthorKind::Human, None).await.unwrap();
        assert_eq!(review.state, ReviewState::Approved);
        assert_eq!(review.reviewer_subject, "bob");

        let listed = repo.list_reviews(mr_id).await.unwrap();
        assert_eq!(listed, vec![review]);
    }

    /// NF-41: `author_kind` round-trips exactly like every other column,
    /// and a resubmission overwrites it just like it already overwrites
    /// `state` — a reviewer's *current* token kind describes their
    /// current review, not whatever kind their first-ever review
    /// happened to carry.
    #[tokio::test]
    async fn author_kind_round_trips_and_is_overwritten_on_resubmission() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let repo = PostgresMrReviewRepository::new(pool);

        let review = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved, ReviewAuthorKind::Agent, None).await.unwrap();
        assert_eq!(review.author_kind, ReviewAuthorKind::Agent);
        let listed = repo.list_reviews(mr_id).await.unwrap();
        assert_eq!(listed[0].author_kind, ReviewAuthorKind::Agent);

        let resubmitted = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved, ReviewAuthorKind::Human, None).await.unwrap();
        assert_eq!(resubmitted.id, review.id, "sanity: still the same upserted row");
        assert_eq!(resubmitted.author_kind, ReviewAuthorKind::Human, "a resubmission must overwrite author_kind, not keep the original");
    }

    #[tokio::test]
    async fn resubmitting_updates_the_same_row_in_place_not_a_second_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let mr_id = make_mr(&pool).await;
        let repo = PostgresMrReviewRepository::new(pool);

        let first = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::ChangesRequested, ReviewAuthorKind::Human, None).await.unwrap();
        let second = repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved, ReviewAuthorKind::Human, None).await.unwrap();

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

        repo.submit_review(Uuid::new_v4(), mr_id, "bob", ReviewState::Approved, ReviewAuthorKind::Human, None).await.unwrap();
        repo.submit_review(Uuid::new_v4(), mr_id, "carol", ReviewState::ChangesRequested, ReviewAuthorKind::Human, None).await.unwrap();

        let listed = repo.list_reviews(mr_id).await.unwrap();
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn required_approvals_satisfied_counts_only_currently_approved_reviews() {
        let reviews = vec![
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "bob".to_string(), state: ReviewState::Approved, author_kind: ReviewAuthorKind::Human, submitted_at: Utc::now() },
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "carol".to_string(), state: ReviewState::Approved, author_kind: ReviewAuthorKind::Human, submitted_at: Utc::now() },
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "dave".to_string(), state: ReviewState::ChangesRequested, author_kind: ReviewAuthorKind::Human, submitted_at: Utc::now() },
        ];

        assert!(required_approvals_satisfied(&reviews, 0));
        assert!(required_approvals_satisfied(&reviews, 2), "exactly two approvals should satisfy a minimum of two");
        assert!(!required_approvals_satisfied(&reviews, 3), "a changes-requested review must not count toward the approval total");
    }

    #[test]
    fn required_human_approvals_satisfied_counts_only_human_authored_approvals() {
        let reviews = vec![
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "bob".to_string(), state: ReviewState::Approved, author_kind: ReviewAuthorKind::Human, submitted_at: Utc::now() },
            MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "release-bot".to_string(), state: ReviewState::Approved, author_kind: ReviewAuthorKind::Agent, submitted_at: Utc::now() },
        ];

        assert!(required_human_approvals_satisfied(&reviews, 0), "the default, agent-review-counts-fully posture");
        assert!(required_human_approvals_satisfied(&reviews, 1), "exactly one human approval satisfies a minimum of one");
        assert!(!required_human_approvals_satisfied(&reviews, 2), "an agent's own approval must not count toward the human-specific minimum");
    }

    #[test]
    fn required_human_approvals_satisfied_with_zero_required_ignores_author_kind_entirely() {
        let agent_only = vec![MrReview { id: Uuid::new_v4(), mr_id: Uuid::new_v4(), reviewer_subject: "release-bot".to_string(), state: ReviewState::Approved, author_kind: ReviewAuthorKind::Agent, submitted_at: Utc::now() }];
        assert!(required_human_approvals_satisfied(&agent_only, 0));
        assert!(required_human_approvals_satisfied(&[], 0), "no reviews at all still satisfies a zero minimum");
    }
}
