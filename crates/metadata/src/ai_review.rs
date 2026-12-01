//! `managed-mr-ai-review` task 1.1 (REQ-CR-014): the repo-level AI review
//! rule, the durable per-`(repo, MR)` marker generation, and the run identity
//! `(repo_id, mr_id, head_sha, generation)`.
//!
//! The rule is one row per repository and disabled until someone configures
//! it ([`AiReviewRuleRepository::get_rule`] returning `None` is the default
//! state). Idempotency lives in the database, not in a process: the unique
//! key on [`AiReviewRun`] is what makes a re-delivered MR event a no-op after
//! a restart or a concurrent delivery, and the upsert in
//! [`AiReviewRuleRepository::observe_title`] is what makes the generation move
//! only on an absent→present marker transition.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

/// The maximum number of reviewer agents one rule may declare.
pub const MAX_REVIEWERS: usize = 5;

/// How the reviewer agents of one run are executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewSequenceMode {
    Sequential,
    Parallel,
}

impl AiReviewSequenceMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            AiReviewSequenceMode::Sequential => "sequential",
            AiReviewSequenceMode::Parallel => "parallel",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "sequential" => Ok(AiReviewSequenceMode::Sequential),
            "parallel" => Ok(AiReviewSequenceMode::Parallel),
            other => Err(Error::Other(format!(
                "unknown ai_review_rule.sequence_mode {other:?} in a stored row"
            ))),
        }
    }
}

/// The durable lifecycle of one review run. Publishing and stale handling
/// are later tasks; this task only needs the states to be storable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewRunState {
    Queued,
    Running,
    Published,
    Stale,
    Cancelled,
    Failed,
}

impl AiReviewRunState {
    pub fn as_str(&self) -> &'static str {
        match self {
            AiReviewRunState::Queued => "queued",
            AiReviewRunState::Running => "running",
            AiReviewRunState::Published => "published",
            AiReviewRunState::Stale => "stale",
            AiReviewRunState::Cancelled => "cancelled",
            AiReviewRunState::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "queued" => Ok(AiReviewRunState::Queued),
            "running" => Ok(AiReviewRunState::Running),
            "published" => Ok(AiReviewRunState::Published),
            "stale" => Ok(AiReviewRunState::Stale),
            "cancelled" => Ok(AiReviewRunState::Cancelled),
            "failed" => Ok(AiReviewRunState::Failed),
            other => Err(Error::Other(format!(
                "unknown ai_review_run.state {other:?} in a stored row"
            ))),
        }
    }
}

/// One reviewer agent a rule declares: which model, which focus, which
/// skills. `position` is the execution order for `Sequential` and the stable
/// identity for `Parallel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewReviewer {
    pub position: i16,
    pub model: String,
    pub focus: String,
    pub skills: Vec<String>,
}

/// The rule as stored for one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRule {
    pub repo_id: RepoId,
    pub enabled: bool,
    pub sequence_mode: AiReviewSequenceMode,
    pub synthesizer_model: Option<String>,
    /// The finite total token budget one run may spend, checked before the
    /// first model call by task 1.3. `None` is only legal while disabled.
    pub token_budget: Option<i64>,
    /// Follow-up tasks for critical findings are opt-in and off by default (D4).
    pub follow_up_tasks: bool,
    pub reviewers: Vec<AiReviewReviewer>,
    pub updated_at: DateTime<Utc>,
}

/// What a caller saves over the repository's rule. The rule is replaced
/// wholesale, so a reviewer removed here is removed from the stored rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRuleConfig {
    pub enabled: bool,
    pub sequence_mode: AiReviewSequenceMode,
    pub synthesizer_model: Option<String>,
    pub token_budget: Option<i64>,
    pub follow_up_tasks: bool,
    pub reviewers: Vec<NewAiReviewReviewer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAiReviewReviewer {
    pub model: String,
    pub focus: String,
    pub skills: Vec<String>,
}

/// The marker state of one `(repo, MR)` pair and the generation it is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiReviewGeneration {
    pub generation: i64,
    pub marker_present: bool,
}

/// One durable review run. `(repo_id, mr_id, head_sha, generation)` is its
/// identity, enforced by a unique constraint rather than an in-memory set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: String,
    pub generation: i64,
    pub state: AiReviewRunState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait AiReviewRuleRepository: Send + Sync {
    /// `None` means the repository has no configured rule — the default,
    /// disabled state.
    async fn get_rule(&self, repo_id: RepoId) -> Result<Option<AiReviewRule>>;

    /// Replaces the repository's rule and its whole reviewer list in one
    /// transaction. Refuses more than [`MAX_REVIEWERS`] reviewers, an empty
    /// model, or an enabled rule without a synthesizer model and a positive
    /// token budget.
    async fn save_rule(&self, repo_id: RepoId, config: AiReviewRuleConfig) -> Result<AiReviewRule>;

    /// Records whether the title currently carries the marker and returns the
    /// resulting generation. The generation increases only on an
    /// absent→present transition, including the implicit initial absence.
    async fn observe_title(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        marker_present: bool,
    ) -> Result<AiReviewGeneration>;

    /// Inserts the run for its identity, answering `None` when that identity
    /// already exists (a re-delivered event or a concurrent duplicate).
    async fn enqueue_run(
        &self,
        id: Uuid,
        repo_id: RepoId,
        mr_id: Uuid,
        head_sha: &str,
        generation: i64,
    ) -> Result<Option<AiReviewRun>>;

    async fn get_run(&self, id: Uuid) -> Result<Option<AiReviewRun>>;

    /// Claims the oldest run that is due: `queued`, or left `running` for longer than
    /// `stale_after_seconds` (a crashed attempt). A claimed run is `running`; `None` means the
    /// queue has nothing to do. `FOR UPDATE SKIP LOCKED` keeps two workers from taking one run.
    async fn claim_run(&self, repo_id: Option<RepoId>, stale_after_seconds: i64) -> Result<Option<AiReviewRun>>;

    /// Cancels the queued/running runs of one `(repo, MR)`, sparing the run
    /// whose `head_sha` is `keep_head_sha` (the one just enqueued for the
    /// current push). `None` cancels every outstanding run — the marker was
    /// removed, or the merge request closed/merged. Best effort: a model call
    /// already in flight still has to lose the publish gate.
    async fn cancel_outstanding_runs(&self, repo_id: RepoId, mr_id: Uuid, keep_head_sha: Option<&str>) -> Result<u64>;

    /// Compare-and-swap on the run state: `expected: None` always applies.
    /// Returns `false` when the row is in another state (or absent), so two
    /// schedulers cannot both move the same run.
    async fn set_run_state(
        &self,
        id: Uuid,
        expected: Option<AiReviewRunState>,
        next: AiReviewRunState,
    ) -> Result<bool>;
}

pub struct PostgresAiReviewRuleRepository {
    pool: PgPool,
}

impl PostgresAiReviewRuleRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn validate(config: &AiReviewRuleConfig) -> Result<()> {
    if config.reviewers.is_empty() {
        return Err(Error::InvalidInput(
            "an AI review rule needs at least one reviewer".to_owned(),
        ));
    }
    if config.reviewers.len() > MAX_REVIEWERS {
        return Err(Error::InvalidInput(format!(
            "an AI review rule allows at most {MAX_REVIEWERS} reviewers"
        )));
    }
    for reviewer in &config.reviewers {
        if reviewer.model.trim().is_empty() {
            return Err(Error::InvalidInput(
                "a reviewer model must not be empty".to_owned(),
            ));
        }
    }
    if let Some(budget) = config.token_budget
        && budget <= 0
    {
        return Err(Error::InvalidInput(
            "the token budget must be positive".to_owned(),
        ));
    }
    if config.enabled && (config.synthesizer_model.is_none() || config.token_budget.is_none()) {
        return Err(Error::InvalidInput(
            "an enabled AI review rule needs a synthesizer model and a token budget".to_owned(),
        ));
    }
    Ok(())
}

#[async_trait]
impl AiReviewRuleRepository for PostgresAiReviewRuleRepository {
    async fn get_rule(&self, repo_id: RepoId) -> Result<Option<AiReviewRule>> {
        let row: Option<(bool, String, Option<String>, Option<i64>, bool, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, sequence_mode, synthesizer_model, token_budget, follow_up_tasks, updated_at FROM ai_review_rule WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review rule: {e}")))?;
        let Some((enabled, sequence_mode, synthesizer_model, token_budget, follow_up_tasks, updated_at)) = row
        else {
            return Ok(None);
        };
        let reviewers: Vec<(i16, String, String, Vec<String>)> = sqlx::query_as(
            "SELECT position, model, focus, skills FROM ai_review_rule_reviewer WHERE repo_id = $1 ORDER BY position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review reviewers: {e}")))?;
        Ok(Some(AiReviewRule {
            repo_id,
            enabled,
            sequence_mode: AiReviewSequenceMode::parse(&sequence_mode)?,
            synthesizer_model,
            token_budget,
            follow_up_tasks,
            reviewers: reviewers
                .into_iter()
                .map(|(position, model, focus, skills)| AiReviewReviewer {
                    position,
                    model,
                    focus,
                    skills,
                })
                .collect(),
            updated_at,
        }))
    }

    async fn save_rule(&self, repo_id: RepoId, config: AiReviewRuleConfig) -> Result<AiReviewRule> {
        validate(&config)?;
        let mut tx = self.pool.begin().await.map_err(|e| {
            Error::Other(format!(
                "failed to start the AI review rule transaction: {e}"
            ))
        })?;
        sqlx::query(
            "INSERT INTO ai_review_rule (repo_id, enabled, sequence_mode, synthesizer_model, token_budget, follow_up_tasks) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (repo_id) DO UPDATE SET enabled = EXCLUDED.enabled, sequence_mode = EXCLUDED.sequence_mode, \
               synthesizer_model = EXCLUDED.synthesizer_model, token_budget = EXCLUDED.token_budget, \
               follow_up_tasks = EXCLUDED.follow_up_tasks, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(config.enabled)
        .bind(config.sequence_mode.as_str())
        .bind(&config.synthesizer_model)
        .bind(config.token_budget)
        .bind(config.follow_up_tasks)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to save the AI review rule: {e}")))?;
        sqlx::query("DELETE FROM ai_review_rule_reviewer WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to replace the AI review reviewers: {e}")))?;
        for (index, reviewer) in config.reviewers.iter().enumerate() {
            sqlx::query(
                "INSERT INTO ai_review_rule_reviewer (repo_id, position, model, focus, skills) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(repo_id.as_uuid())
            .bind(index as i16 + 1)
            .bind(&reviewer.model)
            .bind(&reviewer.focus)
            .bind(&reviewer.skills)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to save an AI review reviewer: {e}")))?;
        }
        tx.commit()
            .await
            .map_err(|e| Error::Other(format!("failed to commit the AI review rule: {e}")))?;
        self.get_rule(repo_id)
            .await?
            .ok_or_else(|| Error::Other("the saved AI review rule cannot be read back".to_owned()))
    }

    async fn observe_title(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        marker_present: bool,
    ) -> Result<AiReviewGeneration> {
        let (generation, marker_present): (i64, bool) = sqlx::query_as(
            "INSERT INTO ai_review_generation (repo_id, mr_id, generation, marker_present) \
             VALUES ($1, $2, CASE WHEN $3 THEN 1 ELSE 0 END, $3) \
             ON CONFLICT (repo_id, mr_id) DO UPDATE SET \
               generation = ai_review_generation.generation + \
                 CASE WHEN EXCLUDED.marker_present AND NOT ai_review_generation.marker_present THEN 1 ELSE 0 END, \
               marker_present = EXCLUDED.marker_present, updated_at = now() \
             RETURNING generation, marker_present",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(marker_present)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record the AI review marker: {e}")))?;
        Ok(AiReviewGeneration {
            generation,
            marker_present,
        })
    }

    async fn enqueue_run(
        &self,
        id: Uuid,
        repo_id: RepoId,
        mr_id: Uuid,
        head_sha: &str,
        generation: i64,
    ) -> Result<Option<AiReviewRun>> {
        let row: Option<(Uuid, Uuid, String, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "INSERT INTO ai_review_run (id, repo_id, mr_id, head_sha, generation) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (repo_id, mr_id, head_sha, generation) DO NOTHING \
             RETURNING id, mr_id, head_sha, generation, state, created_at, updated_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(generation)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue the AI review run: {e}")))?;
        row.map(
            |(id, mr_id, head_sha, generation, state, created_at, updated_at)| {
                Ok(AiReviewRun {
                    id,
                    repo_id,
                    mr_id,
                    head_sha,
                    generation,
                    state: AiReviewRunState::parse(&state)?,
                    created_at,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    async fn get_run(&self, id: Uuid) -> Result<Option<AiReviewRun>> {
        let row: Option<(Uuid, Uuid, Uuid, String, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT id, repo_id, mr_id, head_sha, generation, state, created_at, updated_at FROM ai_review_run WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review run: {e}")))?;
        row.map(
            |(id, repo_id, mr_id, head_sha, generation, state, created_at, updated_at)| {
                Ok(AiReviewRun {
                    id,
                    repo_id: RepoId::new(repo_id),
                    mr_id,
                    head_sha,
                    generation,
                    state: AiReviewRunState::parse(&state)?,
                    created_at,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    async fn claim_run(&self, repo_id: Option<RepoId>, stale_after_seconds: i64) -> Result<Option<AiReviewRun>> {
        let row: Option<(Uuid, Uuid, Uuid, String, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "UPDATE ai_review_run SET state = 'running', updated_at = now() \
             WHERE id = ( \
                 SELECT id FROM ai_review_run \
                 WHERE ($2::uuid IS NULL OR repo_id = $2) \
                   AND (state = 'queued' OR (state = 'running' AND updated_at < now() - ($1::double precision * interval '1 second'))) \
                 ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED \
             ) \
             RETURNING id, repo_id, mr_id, head_sha, generation, state, created_at, updated_at",
        )
        .bind(stale_after_seconds)
        .bind(repo_id.map(|repo_id| repo_id.as_uuid()))
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to claim an AI review run: {e}")))?;
        row.map(|(id, repo_id, mr_id, head_sha, generation, state, created_at, updated_at)| {
            Ok(AiReviewRun { id, repo_id: RepoId::new(repo_id), mr_id, head_sha, generation, state: AiReviewRunState::parse(&state)?, created_at, updated_at })
        })
        .transpose()
    }

    async fn cancel_outstanding_runs(&self, repo_id: RepoId, mr_id: Uuid, keep_head_sha: Option<&str>) -> Result<u64> {
        let updated = sqlx::query(
            "UPDATE ai_review_run SET state = 'cancelled', updated_at = now() \
             WHERE repo_id = $1 AND mr_id = $2 AND state IN ('queued', 'running') AND ($3::text IS NULL OR head_sha <> $3)",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(keep_head_sha)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to cancel the AI review runs: {e}")))?
        .rows_affected();
        Ok(updated)
    }

    async fn set_run_state(
        &self,
        id: Uuid,
        expected: Option<AiReviewRunState>,
        next: AiReviewRunState,
    ) -> Result<bool> {
        let updated = sqlx::query(
            "UPDATE ai_review_run SET state = $2, updated_at = now() WHERE id = $1 AND ($3::text IS NULL OR state = $3)",
        )
        .bind(id)
        .bind(next.as_str())
        .bind(expected.map(|state| state.as_str()))
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to move the AI review run: {e}")))?
        .rows_affected();
        Ok(updated == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MergeRequestRepository;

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

    async fn make_mr(pool: &PgPool, repo_id: RepoId) -> Uuid {
        let id = Uuid::new_v4();
        let merge_requests = crate::PostgresMergeRequestRepository::new(pool.clone());
        merge_requests
            .create(
                id,
                repo_id,
                "master",
                repo_id,
                &format!("feature-{id}"),
                "Review me",
                "",
                "alice",
                false,
                None,
            )
            .await
            .unwrap();
        id
    }

    fn config() -> AiReviewRuleConfig {
        AiReviewRuleConfig {
            enabled: true,
            sequence_mode: AiReviewSequenceMode::Sequential,
            synthesizer_model: Some("synth".to_owned()),
            token_budget: Some(10_000),
            follow_up_tasks: false,
            reviewers: vec![
                NewAiReviewReviewer {
                    model: "opus".to_owned(),
                    focus: "correctness".to_owned(),
                    skills: vec!["review".to_owned()],
                },
                NewAiReviewReviewer {
                    model: "sonnet".to_owned(),
                    focus: "tests".to_owned(),
                    skills: vec![],
                },
            ],
        }
    }

    #[tokio::test]
    async fn a_repository_without_a_rule_is_disabled_and_saving_round_trips_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        assert_eq!(
            rules.get_rule(repo_id).await.unwrap(),
            None,
            "the default state is no configured rule, which is disabled"
        );

        let saved = rules.save_rule(repo_id, config()).await.unwrap();
        assert!(saved.enabled);
        assert_eq!(saved.sequence_mode, AiReviewSequenceMode::Sequential);
        assert_eq!(saved.synthesizer_model.as_deref(), Some("synth"));
        assert_eq!(saved.token_budget, Some(10_000));
        assert_eq!(
            saved
                .reviewers
                .iter()
                .map(|r| r.position)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );

        let mut disabled = config();
        disabled.enabled = false;
        disabled.synthesizer_model = None;
        disabled.token_budget = None;
        disabled.reviewers.truncate(1);
        let saved = rules.save_rule(repo_id, disabled).await.unwrap();
        assert!(
            !saved.enabled,
            "a rule may be saved disabled until someone turns it on"
        );
        assert_eq!(
            saved.reviewers.len(),
            1,
            "saving replaces the whole reviewer list"
        );
    }

    #[tokio::test]
    async fn saving_refuses_more_than_five_reviewers_and_an_enabled_rule_without_a_budget() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        let mut too_many = config();
        too_many.reviewers = (0..=MAX_REVIEWERS)
            .map(|_| NewAiReviewReviewer {
                model: "m".to_owned(),
                focus: String::new(),
                skills: vec![],
            })
            .collect();
        assert!(matches!(
            rules.save_rule(repo_id, too_many).await,
            Err(Error::InvalidInput(_))
        ));

        let mut no_budget = config();
        no_budget.token_budget = None;
        assert!(matches!(
            rules.save_rule(repo_id, no_budget).await,
            Err(Error::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn generation_increases_only_when_the_marker_turns_on() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        assert_eq!(
            rules.observe_title(repo_id, mr_id, false).await.unwrap(),
            AiReviewGeneration {
                generation: 0,
                marker_present: false
            }
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, false)
                .await
                .unwrap()
                .generation,
            0
        );
        assert_eq!(
            rules.observe_title(repo_id, mr_id, true).await.unwrap(),
            AiReviewGeneration {
                generation: 1,
                marker_present: true
            }
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, true)
                .await
                .unwrap()
                .generation,
            1,
            "staying present is not a new generation"
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, false)
                .await
                .unwrap()
                .generation,
            1,
            "removing the marker does not consume a generation"
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, true)
                .await
                .unwrap()
                .generation,
            2,
            "adding it back is a new generation"
        );
    }

    #[tokio::test]
    async fn the_same_run_identity_is_enqueued_once_at_the_database() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);
        let generation = rules
            .observe_title(repo_id, mr_id, true)
            .await
            .unwrap()
            .generation;
        let head = "a".repeat(40);

        let first = rules
            .enqueue_run(Uuid::new_v4(), repo_id, mr_id, &head, generation)
            .await
            .unwrap();
        let duplicate = rules
            .enqueue_run(Uuid::new_v4(), repo_id, mr_id, &head, generation)
            .await
            .unwrap();
        assert!(first.is_some());
        assert_eq!(
            duplicate, None,
            "a re-delivered event or restart must not create a second run for the same identity"
        );

        let next_generation = rules
            .observe_title(repo_id, mr_id, true)
            .await
            .unwrap()
            .generation;
        assert!(
            rules
                .enqueue_run(Uuid::new_v4(), repo_id, mr_id, &head, next_generation + 1)
                .await
                .unwrap()
                .is_some(),
            "a new generation is a new work identity"
        );

        let unseen_mr = make_mr(&rules.pool, repo_id).await;
        assert!(
            rules
                .enqueue_run(Uuid::new_v4(), repo_id, unseen_mr, &head, 1)
                .await
                .is_err(),
            "a run must name a generation the repository has already observed"
        );
    }

    #[tokio::test]
    async fn run_state_moves_by_compare_and_swap() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);
        let generation = rules
            .observe_title(repo_id, mr_id, true)
            .await
            .unwrap()
            .generation;
        let run = rules
            .enqueue_run(Uuid::new_v4(), repo_id, mr_id, &"b".repeat(40), generation)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.state, AiReviewRunState::Queued);

        assert!(
            rules
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Queued),
                    AiReviewRunState::Running
                )
                .await
                .unwrap()
        );
        assert!(
            !rules
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Queued),
                    AiReviewRunState::Running
                )
                .await
                .unwrap(),
            "the second scheduler sees the state already moved"
        );
        assert_eq!(
            rules.get_run(run.id).await.unwrap().unwrap().state,
            AiReviewRunState::Running
        );
    }
}
