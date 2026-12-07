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
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

/// The maximum number of reviewer agents one rule may declare.
pub const MAX_REVIEWERS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReviewProcessStage {
    pub profiles: Vec<Uuid>,
    pub mode: AiReviewSequenceMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewProcess {
    pub id: Uuid,
    pub org_id: Option<Uuid>,
    pub repo_id: Option<RepoId>,
    pub tag: String,
    pub stages: Vec<AiReviewProcessStage>,
    pub supervisor_profile_id: Uuid,
    pub version: i32,
    pub updated_by: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewProcessConfig {
    pub org_id: Option<Uuid>,
    pub repo_id: Option<RepoId>,
    pub tag: String,
    pub stages: Vec<AiReviewProcessStage>,
    pub supervisor_profile_id: Uuid,
    pub updated_by: String,
}

/// Which user-controlled signal opts a merge request into AI review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewTriggerMode {
    Title,
    Tags,
}

impl AiReviewTriggerMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Tags => "tags",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "title" => Ok(Self::Title),
            "tags" => Ok(Self::Tags),
            other => Err(Error::Other(format!(
                "unknown ai_review_rule.trigger_mode {other:?} in a stored row"
            ))),
        }
    }
}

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

impl Serialize for AiReviewSequenceMode {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AiReviewSequenceMode {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

/// The durable lifecycle of one review run. Publishing and stale handling
/// are later tasks; this task only needs the states to be storable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewRunState {
    Queued,
    Running,
    Published,
    DryRunCompleted,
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
            AiReviewRunState::DryRunCompleted => "dry_run_completed",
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
            "dry_run_completed" => Ok(AiReviewRunState::DryRunCompleted),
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
    pub trigger_mode: AiReviewTriggerMode,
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
    pub trigger_mode: AiReviewTriggerMode,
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

/// Inputs that identify one observed MR trigger selection.
#[derive(Debug, Clone, Copy)]
pub struct AiReviewSelection<'a> {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub trigger_mode: AiReviewTriggerMode,
    pub selected_tag: Option<&'a str>,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub active: bool,
}

/// Inputs for inserting one durable AI review run.
#[derive(Debug, Clone, Copy)]
pub struct NewAiReviewRun<'a> {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: &'a str,
    pub base_sha: &'a str,
    pub selected_tag: &'a str,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub generation: i64,
}

/// Inputs for an idempotent human-triggered AI review rerun.
#[derive(Debug, Clone, Copy)]
pub struct ManualAiReviewRerun<'a> {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub idempotency_key: &'a str,
    pub trigger_mode: AiReviewTriggerMode,
    pub head_sha: &'a str,
    pub base_sha: &'a str,
    pub selected_tag: &'a str,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
}

/// One durable review run, pinned to both git sides and the selected process tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: String,
    pub base_sha: String,
    pub selected_tag: String,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub current_stage: i16,
    pub generation: i64,
    pub state: AiReviewRunState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewDeploymentSlot {
    Acquired(Uuid),
    Busy(DateTime<Utc>),
}

#[async_trait]
pub trait AiReviewRuleRepository: Send + Sync {
    async fn list_processes(
        &self,
        org_id: Option<Uuid>,
        repo_id: Option<RepoId>,
    ) -> Result<Vec<AiReviewProcess>>;
    async fn save_process(&self, config: AiReviewProcessConfig) -> Result<AiReviewProcess>;
    async fn get_process_version(&self, id: Uuid, version: i32) -> Result<Option<AiReviewProcess>>;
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

    /// Records the selected trigger/process. A new active selection advances generation.
    async fn observe_selection(
        &self,
        selection: AiReviewSelection<'_>,
    ) -> Result<AiReviewGeneration>;

    /// Inserts the run for its identity, answering `None` when that identity
    /// already exists (a re-delivered event or a concurrent duplicate).
    async fn enqueue_run(&self, run: NewAiReviewRun<'_>) -> Result<Option<AiReviewRun>>;

    async fn get_run(&self, id: Uuid) -> Result<Option<AiReviewRun>>;

    /// Claims the oldest run that is due: `queued`, or left `running` for longer than
    /// `stale_after_seconds` (a crashed attempt). A claimed run is `running`; `None` means the
    /// queue has nothing to do. `FOR UPDATE SKIP LOCKED` keeps two workers from taking one run.
    async fn claim_run(
        &self,
        repo_id: Option<RepoId>,
        stale_after_seconds: i64,
    ) -> Result<Option<AiReviewRun>>;

    async fn retry_count(&self, run_id: Uuid) -> Result<i32>;

    async fn reschedule_run(
        &self,
        run_id: Uuid,
        retry_at: DateTime<Utc>,
        retry_limit: Option<i32>,
    ) -> Result<bool>;

    async fn acquire_deployment_slot(
        &self,
        deployment_id: Uuid,
        run_id: Uuid,
        max_concurrency: i32,
        lease_seconds: i32,
    ) -> Result<AiReviewDeploymentSlot>;

    async fn release_deployment_slot(&self, slot_id: Uuid) -> Result<()>;

    /// Cancels the queued/running runs of one `(repo, MR)`, sparing the run
    /// whose `head_sha` is `keep_head_sha` (the one just enqueued for the
    /// current push). `None` cancels every outstanding run — the marker was
    /// removed, or the merge request closed/merged. Best effort: a model call
    /// already in flight still has to lose the publish gate.
    async fn cancel_outstanding_runs(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        keep_head_sha: Option<&str>,
    ) -> Result<u64>;

    async fn cancel_runs_except_identity(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        head_sha: &str,
        base_sha: &str,
        generation: i64,
        selected_tag: &str,
    ) -> Result<u64>;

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

#[derive(sqlx::FromRow)]
struct ClaimedAiReviewRunRow {
    id: Uuid,
    repo_id: Uuid,
    mr_id: Uuid,
    head_sha: String,
    base_sha: String,
    selected_tag: String,
    process_id: Option<Uuid>,
    process_version: Option<i32>,
    current_stage: i16,
    generation: i64,
    state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    fairness_key: Uuid,
}

impl PostgresAiReviewRuleRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Creates one new generation for a human rerun, idempotent by caller key.
    pub async fn manual_rerun(&self, request: ManualAiReviewRerun<'_>) -> Result<AiReviewRun> {
        let ManualAiReviewRerun {
            id,
            repo_id,
            mr_id,
            idempotency_key,
            trigger_mode,
            head_sha,
            base_sha,
            selected_tag,
            process_id,
            process_version,
        } = request;
        if idempotency_key.trim().is_empty() || idempotency_key.len() > 200 {
            return Err(Error::InvalidInput(
                "Idempotency-Key must contain 1 to 200 characters".to_owned(),
            ));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        let lock_key = format!("ai-review-rerun:{repo_id}:{mr_id}:{idempotency_key}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(lock_key)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!("failed to lock AI review rerun key: {error}"))
            })?;
        let existing: Option<ManualAiReviewRunRow> = sqlx::query_as(
            "SELECT run.id, run.repo_id, run.mr_id, run.head_sha, run.base_sha, run.selected_tag, run.process_id, run.process_version, run.current_stage, run.generation, run.state, run.created_at, run.updated_at \
             FROM ai_review_manual_request request JOIN ai_review_run run ON run.id = request.review_run_id \
             WHERE request.repo_id = $1 AND request.mr_id = $2 AND request.idempotency_key = $3",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(idempotency_key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review rerun key: {error}")))?;
        if let Some(row) = existing {
            tx.commit()
                .await
                .map_err(|error| Error::Other(error.to_string()))?;
            return run_from_manual_row(row);
        }
        let generation: i64 = sqlx::query_scalar(
            "INSERT INTO ai_review_generation (repo_id, mr_id, generation, marker_present, trigger_mode, selected_tag, process_id, process_version) \
             VALUES ($1, $2, 1, true, $3, $4, $5, COALESCE($6, 0)) \
             ON CONFLICT (repo_id, mr_id) DO UPDATE SET generation = ai_review_generation.generation + 1, \
               marker_present = true, trigger_mode = EXCLUDED.trigger_mode, selected_tag = EXCLUDED.selected_tag, \
               process_id = EXCLUDED.process_id, process_version = EXCLUDED.process_version, updated_at = now() \
             RETURNING generation",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(trigger_mode.as_str())
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to advance AI review generation: {error}")))?;
        let row: ManualAiReviewRunRow = sqlx::query_as(
            "INSERT INTO ai_review_run (id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, generation) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             RETURNING id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(generation)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to create manual AI review run: {error}")))?;
        sqlx::query("INSERT INTO ai_review_manual_request (repo_id, mr_id, idempotency_key, review_run_id) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid()).bind(mr_id).bind(idempotency_key).bind(id)
            .execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to store AI review rerun key: {error}")))?;
        tx.commit()
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        run_from_manual_row(row)
    }
}

type ManualAiReviewRunRow = (
    Uuid,
    Uuid,
    Uuid,
    String,
    String,
    String,
    Option<Uuid>,
    Option<i32>,
    i16,
    i64,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
);

fn run_from_manual_row(row: ManualAiReviewRunRow) -> Result<AiReviewRun> {
    Ok(AiReviewRun {
        id: row.0,
        repo_id: RepoId::new(row.1),
        mr_id: row.2,
        head_sha: row.3,
        base_sha: row.4,
        selected_tag: row.5,
        process_id: row.6,
        process_version: row.7,
        current_stage: row.8,
        generation: row.9,
        state: AiReviewRunState::parse(&row.10)?,
        created_at: row.11,
        updated_at: row.12,
    })
}

fn validate(config: &AiReviewRuleConfig) -> Result<()> {
    if config.trigger_mode == AiReviewTriggerMode::Title && config.reviewers.is_empty() {
        return Err(Error::InvalidInput(
            "a title-triggered AI review rule needs at least one reviewer".to_owned(),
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
    if config.enabled && config.token_budget.is_none() {
        return Err(Error::InvalidInput(
            "an enabled AI review rule needs a positive token budget".to_owned(),
        ));
    }
    if config.enabled
        && config.trigger_mode == AiReviewTriggerMode::Title
        && config.synthesizer_model.is_none()
    {
        return Err(Error::InvalidInput(
            "a title-triggered AI review rule needs a synthesizer model".to_owned(),
        ));
    }
    Ok(())
}

/// Performs the deterministic rule-shape checks before provider admission work.
pub fn validate_ai_review_rule(config: &AiReviewRuleConfig) -> Result<()> {
    validate(config)
}

#[async_trait]
impl AiReviewRuleRepository for PostgresAiReviewRuleRepository {
    async fn list_processes(
        &self,
        org_id: Option<Uuid>,
        repo_id: Option<RepoId>,
    ) -> Result<Vec<AiReviewProcess>> {
        let rows: Vec<(Uuid, Option<Uuid>, Option<Uuid>, String, serde_json::Value, Uuid, i32, String, DateTime<Utc>)> =
            sqlx::query_as("SELECT id, org_id, repo_id, tag, stages, supervisor_profile_id, version, updated_by, updated_at FROM ai_review_process WHERE ($1::uuid IS NULL OR org_id = $1) AND ($2::uuid IS NULL OR repo_id = $2) ORDER BY tag")
                .bind(org_id).bind(repo_id.map(|id| id.as_uuid())).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter()
            .map(
                |(
                    id,
                    org_id,
                    repo_id,
                    tag,
                    stages,
                    supervisor_profile_id,
                    version,
                    updated_by,
                    updated_at,
                )| {
                    let stages = serde_json::from_value(stages).map_err(|e| {
                        Error::Other(format!("invalid stored AI review stages: {e}"))
                    })?;
                    Ok(AiReviewProcess {
                        id,
                        org_id,
                        repo_id: repo_id.map(RepoId::new),
                        tag,
                        stages,
                        supervisor_profile_id,
                        version,
                        updated_by,
                        updated_at,
                    })
                },
            )
            .collect()
    }

    async fn get_process_version(&self, id: Uuid, version: i32) -> Result<Option<AiReviewProcess>> {
        let row: Option<(serde_json::Value, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT config, changed_by, changed_at FROM ai_review_process_history WHERE process_id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review process version: {error}")))?;
        let Some((config, updated_by, updated_at)) = row else {
            return Ok(None);
        };
        let uuid_field = |name: &str| -> Result<Option<Uuid>> {
            config
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(Uuid::parse_str)
                .transpose()
                .map_err(|error| {
                    Error::Other(format!(
                        "invalid {name} in AI review process history: {error}"
                    ))
                })
        };
        let tag = config
            .get("tag")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::Other("AI review process history has no tag".to_owned()))?;
        let stages = serde_json::from_value(config.get("stages").cloned().unwrap_or_default())
            .map_err(|error| {
                Error::Other(format!("invalid AI review process history stages: {error}"))
            })?;
        let supervisor_profile_id = uuid_field("supervisor_profile_id")?.ok_or_else(|| {
            Error::Other("AI review process history has no supervisor profile".to_owned())
        })?;
        Ok(Some(AiReviewProcess {
            id,
            org_id: uuid_field("org_id")?,
            repo_id: uuid_field("repo_id")?.map(RepoId::new),
            tag: tag.to_owned(),
            stages,
            supervisor_profile_id,
            version,
            updated_by,
            updated_at,
        }))
    }

    async fn save_process(&self, config: AiReviewProcessConfig) -> Result<AiReviewProcess> {
        let tag = config.tag.trim();
        if tag.is_empty()
            || config.org_id.is_some() == config.repo_id.is_some()
            || config.stages.is_empty()
            || config.updated_by.trim().is_empty()
            || config.stages.iter().any(|stage| stage.profiles.is_empty())
        {
            return Err(Error::InvalidInput(
                "AI review process needs exactly one scope, a tag, and non-empty stages".to_owned(),
            ));
        }
        let stages =
            serde_json::to_value(&config.stages).map_err(|e| Error::Other(e.to_string()))?;
        let id = Uuid::new_v4();
        let query = if let Some(org_id) = config.org_id {
            sqlx::query_as("INSERT INTO ai_review_process (id, org_id, repo_id, tag, stages, supervisor_profile_id, updated_by) VALUES ($1, $2, NULL, $3, $4, $5, $6) ON CONFLICT (org_id, tag) WHERE org_id IS NOT NULL DO UPDATE SET stages = EXCLUDED.stages, supervisor_profile_id = EXCLUDED.supervisor_profile_id, version = ai_review_process.version + 1, updated_by = EXCLUDED.updated_by, updated_at = now() RETURNING id, org_id, repo_id, tag, stages, supervisor_profile_id, version, updated_by, updated_at")
                .bind(id).bind(org_id).bind(tag).bind(stages).bind(config.supervisor_profile_id).bind(&config.updated_by)
        } else {
            sqlx::query_as("INSERT INTO ai_review_process (id, org_id, repo_id, tag, stages, supervisor_profile_id, updated_by) VALUES ($1, NULL, $2, $3, $4, $5, $6) ON CONFLICT (repo_id, tag) WHERE repo_id IS NOT NULL DO UPDATE SET stages = EXCLUDED.stages, supervisor_profile_id = EXCLUDED.supervisor_profile_id, version = ai_review_process.version + 1, updated_by = EXCLUDED.updated_by, updated_at = now() RETURNING id, org_id, repo_id, tag, stages, supervisor_profile_id, version, updated_by, updated_at")
                .bind(id).bind(config.repo_id.map(|repo_id| repo_id.as_uuid())).bind(tag).bind(stages).bind(config.supervisor_profile_id).bind(&config.updated_by)
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let row: (
            Uuid,
            Option<Uuid>,
            Option<Uuid>,
            String,
            serde_json::Value,
            Uuid,
            i32,
            String,
            DateTime<Utc>,
        ) = query
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let history_config = serde_json::json!({"tag": &row.3, "org_id": row.1, "repo_id": row.2, "stages": &row.4, "supervisor_profile_id": row.5});
        sqlx::query("INSERT INTO ai_review_process_history (process_id, version, config, changed_by) VALUES ($1, $2, $3, $4)")
            .bind(row.0).bind(row.6).bind(history_config).bind(&config.updated_by).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        let stages = serde_json::from_value(row.4).map_err(|e| Error::Other(e.to_string()))?;
        Ok(AiReviewProcess {
            id: row.0,
            org_id: row.1,
            repo_id: row.2.map(RepoId::new),
            tag: row.3,
            stages,
            supervisor_profile_id: row.5,
            version: row.6,
            updated_by: row.7,
            updated_at: row.8,
        })
    }

    async fn get_rule(&self, repo_id: RepoId) -> Result<Option<AiReviewRule>> {
        let row: Option<(bool, String, String, Option<String>, Option<i64>, bool, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, trigger_mode, sequence_mode, synthesizer_model, token_budget, follow_up_tasks, updated_at FROM ai_review_rule WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review rule: {e}")))?;
        let Some((
            enabled,
            trigger_mode,
            sequence_mode,
            synthesizer_model,
            token_budget,
            follow_up_tasks,
            updated_at,
        )) = row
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
            trigger_mode: AiReviewTriggerMode::parse(&trigger_mode)?,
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
            "INSERT INTO ai_review_rule (repo_id, enabled, trigger_mode, sequence_mode, synthesizer_model, token_budget, follow_up_tasks) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (repo_id) DO UPDATE SET enabled = EXCLUDED.enabled, trigger_mode = EXCLUDED.trigger_mode, sequence_mode = EXCLUDED.sequence_mode, \
               synthesizer_model = EXCLUDED.synthesizer_model, token_budget = EXCLUDED.token_budget, \
               follow_up_tasks = EXCLUDED.follow_up_tasks, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(config.enabled)
        .bind(config.trigger_mode.as_str())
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
        self.observe_selection(AiReviewSelection {
            repo_id,
            mr_id,
            trigger_mode: AiReviewTriggerMode::Title,
            selected_tag: marker_present.then_some("AI Review"),
            process_id: None,
            process_version: None,
            active: marker_present,
        })
        .await
    }

    async fn observe_selection(
        &self,
        selection: AiReviewSelection<'_>,
    ) -> Result<AiReviewGeneration> {
        let AiReviewSelection {
            repo_id,
            mr_id,
            trigger_mode,
            selected_tag,
            process_id,
            process_version,
            active,
        } = selection;
        let (generation, marker_present): (i64, bool) = sqlx::query_as(
            "INSERT INTO ai_review_generation (repo_id, mr_id, generation, marker_present, trigger_mode, selected_tag, process_id, process_version) \
             VALUES ($1, $2, CASE WHEN $7 THEN 1 ELSE 0 END, $7, $3, $4, $5, COALESCE($6, 0)) \
             ON CONFLICT (repo_id, mr_id) DO UPDATE SET \
               generation = ai_review_generation.generation + CASE WHEN EXCLUDED.marker_present AND ( \
                 NOT ai_review_generation.marker_present OR \
                 ai_review_generation.trigger_mode <> EXCLUDED.trigger_mode OR \
                 ai_review_generation.selected_tag IS DISTINCT FROM EXCLUDED.selected_tag OR \
                 ai_review_generation.process_id IS DISTINCT FROM EXCLUDED.process_id OR \
                 ai_review_generation.process_version <> EXCLUDED.process_version \
               ) THEN 1 ELSE 0 END, \
               marker_present = EXCLUDED.marker_present, trigger_mode = EXCLUDED.trigger_mode, \
               selected_tag = EXCLUDED.selected_tag, process_id = EXCLUDED.process_id, \
               process_version = EXCLUDED.process_version, updated_at = now() \
             RETURNING generation, marker_present",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(trigger_mode.as_str())
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(active)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record the AI review selection: {e}")))?;
        Ok(AiReviewGeneration {
            generation,
            marker_present,
        })
    }

    async fn enqueue_run(&self, run: NewAiReviewRun<'_>) -> Result<Option<AiReviewRun>> {
        let NewAiReviewRun {
            id,
            repo_id,
            mr_id,
            head_sha,
            base_sha,
            selected_tag,
            process_id,
            process_version,
            generation,
        } = run;
        let row: Option<(Uuid, Uuid, String, String, String, Option<Uuid>, Option<i32>, i16, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "INSERT INTO ai_review_run (id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, generation) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT (repo_id, mr_id, head_sha, base_sha, generation, selected_tag) WHERE dry_run = false DO NOTHING \
             RETURNING id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(generation)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue the AI review run: {e}")))?;
        row.map(
            |(
                id,
                mr_id,
                head_sha,
                base_sha,
                selected_tag,
                process_id,
                process_version,
                current_stage,
                generation,
                state,
                created_at,
                updated_at,
            )| {
                Ok(AiReviewRun {
                    id,
                    repo_id,
                    mr_id,
                    head_sha,
                    base_sha,
                    selected_tag,
                    process_id,
                    process_version,
                    current_stage,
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
        let row: Option<(Uuid, Uuid, Uuid, String, String, String, Option<Uuid>, Option<i32>, i16, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at FROM ai_review_run WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review run: {e}")))?;
        row.map(
            |(
                id,
                repo_id,
                mr_id,
                head_sha,
                base_sha,
                selected_tag,
                process_id,
                process_version,
                current_stage,
                generation,
                state,
                created_at,
                updated_at,
            )| {
                Ok(AiReviewRun {
                    id,
                    repo_id: RepoId::new(repo_id),
                    mr_id,
                    head_sha,
                    base_sha,
                    selected_tag,
                    process_id,
                    process_version,
                    current_stage,
                    generation,
                    state: AiReviewRunState::parse(&state)?,
                    created_at,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    async fn claim_run(
        &self,
        repo_id: Option<RepoId>,
        stale_after_seconds: i64,
    ) -> Result<Option<AiReviewRun>> {
        let mut tx = self.pool.begin().await.map_err(|error| {
            Error::Other(format!(
                "failed to open the AI review claim transaction: {error}"
            ))
        })?;
        sqlx::query(
            "INSERT INTO ai_review_queue_schedule (fairness_key) \
             SELECT DISTINCT COALESCE(repository.org_id, repository.id) \
             FROM ai_review_run \
             JOIN repository ON repository.id = ai_review_run.repo_id \
             WHERE ($1::uuid IS NULL OR ai_review_run.repo_id = $1) \
               AND ai_review_run.state IN ('queued', 'running') \
             ON CONFLICT (fairness_key) DO NOTHING",
        )
        .bind(repo_id.map(|repo_id| repo_id.as_uuid()))
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to prepare AI review organization queue: {error}"
            ))
        })?;

        let row: Option<ClaimedAiReviewRunRow> = sqlx::query_as(
            "WITH candidate AS ( \
                 SELECT run.id, COALESCE(repository.org_id, repository.id) AS fairness_key \
                 FROM ai_review_run run \
                 JOIN repository ON repository.id = run.repo_id \
                 JOIN ai_review_queue_schedule schedule ON schedule.fairness_key = COALESCE(repository.org_id, repository.id) \
                 WHERE ($2::uuid IS NULL OR run.repo_id = $2) \
                   AND ((run.state = 'queued' AND run.retry_at <= now()) OR \
                        (run.state = 'running' AND run.updated_at < now() - ($1::double precision * interval '1 second'))) \
                 ORDER BY schedule.last_claimed_at NULLS FIRST, run.created_at, run.id \
                 LIMIT 1 FOR UPDATE OF schedule, run SKIP LOCKED \
             ) \
             UPDATE ai_review_run run SET state = 'running', updated_at = now() \
             FROM candidate \
             WHERE run.id = candidate.id \
             RETURNING run.id, run.repo_id, run.mr_id, run.head_sha, run.base_sha, run.selected_tag, \
                       run.process_id, run.process_version, run.current_stage, run.generation, run.state, \
                       run.created_at, run.updated_at, candidate.fairness_key",
        )
        .bind(stale_after_seconds)
        .bind(repo_id.map(|repo_id| repo_id.as_uuid()))
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to claim an AI review run: {error}")))?;
        if let Some(row) = &row {
            sqlx::query("UPDATE ai_review_queue_schedule SET last_claimed_at = now() WHERE fairness_key = $1")
                .bind(row.fairness_key)
                .execute(&mut *tx)
                .await
                .map_err(|error| Error::Other(format!("failed to record AI review organization service: {error}")))?;
        }
        tx.commit().await.map_err(|error| {
            Error::Other(format!("failed to commit the AI review claim: {error}"))
        })?;
        row.map(|row| {
            Ok(AiReviewRun {
                id: row.id,
                repo_id: RepoId::new(row.repo_id),
                mr_id: row.mr_id,
                head_sha: row.head_sha,
                base_sha: row.base_sha,
                selected_tag: row.selected_tag,
                process_id: row.process_id,
                process_version: row.process_version,
                current_stage: row.current_stage,
                generation: row.generation,
                state: AiReviewRunState::parse(&row.state)?,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
        })
        .transpose()
    }

    async fn retry_count(&self, run_id: Uuid) -> Result<i32> {
        sqlx::query_scalar("SELECT retry_count FROM ai_review_run WHERE id = $1")
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| {
                Error::Other(format!("failed to read AI review retry count: {error}"))
            })?
            .ok_or_else(|| Error::NotFound(format!("AI review run {run_id} is not available")))
    }

    async fn reschedule_run(
        &self,
        run_id: Uuid,
        retry_at: DateTime<Utc>,
        retry_limit: Option<i32>,
    ) -> Result<bool> {
        let query = match retry_limit {
            Some(_) => {
                "UPDATE ai_review_run SET state = 'queued', retry_at = $2, retry_count = retry_count + 1, updated_at = now() WHERE id = $1 AND state = 'running' AND retry_count < $3"
            }
            None => {
                "UPDATE ai_review_run SET state = 'queued', retry_at = $2, updated_at = now() WHERE id = $1 AND state = 'running'"
            }
        };
        let mut request = sqlx::query(query).bind(run_id).bind(retry_at);
        if let Some(retry_limit) = retry_limit {
            request = request.bind(retry_limit);
        }
        let changed = request
            .execute(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to reschedule AI review run: {error}")))?
            .rows_affected();
        Ok(changed == 1)
    }

    async fn acquire_deployment_slot(
        &self,
        deployment_id: Uuid,
        run_id: Uuid,
        max_concurrency: i32,
        lease_seconds: i32,
    ) -> Result<AiReviewDeploymentSlot> {
        if max_concurrency < 1 || lease_seconds < 1 {
            return Err(Error::InvalidInput(
                "AI review deployment slot limits must be positive".to_owned(),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(|error| {
            Error::Other(format!(
                "failed to open AI review deployment slot transaction: {error}"
            ))
        })?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(deployment_id)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to lock AI review deployment slots: {error}"
                ))
            })?;
        sqlx::query("DELETE FROM ai_review_deployment_slot WHERE deployment_id = $1 AND expires_at <= now()")
            .bind(deployment_id)
            .execute(&mut *tx)
            .await
            .map_err(|error| Error::Other(format!("failed to clear expired AI review deployment slots: {error}")))?;
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ai_review_deployment_slot WHERE deployment_id = $1",
        )
        .bind(deployment_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to count AI review deployment slots: {error}"
            ))
        })?;
        let result = if active >= i64::from(max_concurrency) {
            let retry_at: DateTime<Utc> = sqlx::query_scalar(
                "SELECT min(expires_at) FROM ai_review_deployment_slot WHERE deployment_id = $1",
            )
            .bind(deployment_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to read AI review deployment slot expiry: {error}"
                ))
            })?;
            AiReviewDeploymentSlot::Busy(retry_at)
        } else {
            let slot_id = Uuid::new_v4();
            sqlx::query("INSERT INTO ai_review_deployment_slot (id, deployment_id, run_id, expires_at) VALUES ($1, $2, $3, now() + ($4::double precision * interval '1 second'))")
                .bind(slot_id)
                .bind(deployment_id)
                .bind(run_id)
                .bind(lease_seconds)
                .execute(&mut *tx)
                .await
                .map_err(|error| Error::Other(format!("failed to acquire AI review deployment slot: {error}")))?;
            AiReviewDeploymentSlot::Acquired(slot_id)
        };
        tx.commit().await.map_err(|error| {
            Error::Other(format!(
                "failed to commit AI review deployment slot: {error}"
            ))
        })?;
        Ok(result)
    }

    async fn release_deployment_slot(&self, slot_id: Uuid) -> Result<()> {
        sqlx::query("DELETE FROM ai_review_deployment_slot WHERE id = $1")
            .bind(slot_id)
            .execute(&self.pool)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to release AI review deployment slot: {error}"
                ))
            })?;
        Ok(())
    }

    async fn cancel_outstanding_runs(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        keep_head_sha: Option<&str>,
    ) -> Result<u64> {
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

    async fn cancel_runs_except_identity(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        head_sha: &str,
        base_sha: &str,
        generation: i64,
        selected_tag: &str,
    ) -> Result<u64> {
        let updated = sqlx::query(
            "UPDATE ai_review_run SET state = 'cancelled', updated_at = now() \
             WHERE repo_id = $1 AND mr_id = $2 AND state IN ('queued', 'running') \
               AND NOT (head_sha = $3 AND base_sha = $4 AND generation = $5 AND selected_tag = $6)",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(generation)
        .bind(selected_tag)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to cancel superseded AI review runs: {e}")))?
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

    async fn make_org(pool: &PgPool) -> Uuid {
        let id = Uuid::new_v4();
        let slug = format!("org_{}", id.simple());
        sqlx::query(
            "INSERT INTO organization (id, name, slug, path) VALUES ($1, $2, $3, text2ltree($3))",
        )
        .bind(id)
        .bind(&slug)
        .bind(&slug)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    async fn make_repo_in_org(pool: &PgPool, org_id: Uuid) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path, org_id) VALUES ($1, $2, $3, $4)")
            .bind(id.as_uuid())
            .bind(format!("repo-{id}"))
            .bind(format!("/tmp/repo-{id}"))
            .bind(org_id)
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
            trigger_mode: AiReviewTriggerMode::Title,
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
            .enqueue_run(NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id,
                mr_id,
                head_sha: &head,
                base_sha: "base",
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
            .await
            .unwrap();
        let duplicate = rules
            .enqueue_run(NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id,
                mr_id,
                head_sha: &head,
                base_sha: "base",
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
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
                .enqueue_run(NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    mr_id,
                    head_sha: &head,
                    base_sha: "base",
                    selected_tag: "AI Review",
                    process_id: None,
                    process_version: None,
                    generation: next_generation + 1,
                })
                .await
                .unwrap()
                .is_some(),
            "a new generation is a new work identity"
        );

        let unseen_mr = make_mr(&rules.pool, repo_id).await;
        assert!(
            rules
                .enqueue_run(NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    mr_id: unseen_mr,
                    head_sha: &head,
                    base_sha: "base",
                    selected_tag: "AI Review",
                    process_id: None,
                    process_version: None,
                    generation: 1,
                })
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
            .enqueue_run(NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id,
                mr_id,
                head_sha: &"b".repeat(40),
                base_sha: &"a".repeat(40),
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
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

    #[tokio::test]
    async fn claiming_a_run_services_another_organization_before_the_same_org_again() {
        let pool = test_support::ephemeral_db_pool().await;
        let first_org = make_org(&pool).await;
        let second_org = make_org(&pool).await;
        let first_repo = make_repo_in_org(&pool, first_org).await;
        let second_repo = make_repo_in_org(&pool, second_org).await;
        let rules = PostgresAiReviewRuleRepository::new(pool.clone());

        let mut queued = Vec::new();
        for (repo_id, marker) in [(first_repo, "a"), (first_repo, "b"), (second_repo, "c")] {
            let mr_id = make_mr(&pool, repo_id).await;
            let generation = rules
                .observe_title(repo_id, mr_id, true)
                .await
                .unwrap()
                .generation;
            let head = marker.repeat(40);
            let run = rules
                .enqueue_run(NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    mr_id,
                    head_sha: &head,
                    base_sha: "base",
                    selected_tag: "AI Review",
                    process_id: None,
                    process_version: None,
                    generation,
                })
                .await
                .unwrap()
                .unwrap();
            queued.push(run);
        }
        sqlx::query("UPDATE ai_review_run SET created_at = CASE id WHEN $1 THEN '2020-01-01T00:00:00Z'::timestamptz WHEN $2 THEN '2020-01-02T00:00:00Z'::timestamptz ELSE '2020-01-03T00:00:00Z'::timestamptz END WHERE id = ANY($3)")
            .bind(queued[0].id)
            .bind(queued[1].id)
            .bind(queued.iter().map(|run| run.id).collect::<Vec<_>>())
            .execute(&pool)
            .await
            .unwrap();

        let claimed = rules.claim_run(None, 600).await.unwrap().unwrap();
        assert_eq!(claimed.id, queued[0].id);
        rules
            .set_run_state(
                claimed.id,
                Some(AiReviewRunState::Running),
                AiReviewRunState::Published,
            )
            .await
            .unwrap();

        let next = rules.claim_run(None, 600).await.unwrap().unwrap();
        assert_eq!(
            next.id, queued[2].id,
            "an older second run from one organization must not starve another organization"
        );
    }

    #[tokio::test]
    async fn review_process_schema_is_applied_by_registered_migrations() {
        let pool = test_support::ephemeral_db_pool().await;
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('public.ai_review_process') IS NOT NULL")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            exists,
            "the registered migration chain must create ai_review_process"
        );
    }

    #[tokio::test]
    async fn review_process_round_trips_ordered_stages_for_organization_and_repository() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug) VALUES ($1, 'Review', $2)")
            .bind(org_id)
            .bind(format!("review_{}", &org_id.simple().to_string()[..8]))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1")
            .bind(repo_id.as_uuid())
            .bind(org_id)
            .execute(&pool)
            .await
            .unwrap();
        let profile = sqlx::query_scalar::<_, Uuid>("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, 'profile', $2, 1, 'test') RETURNING id")
            .bind(org_id).bind(format!("reviewer-{}", &org_id.simple().to_string()[..8])).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{}'::jsonb, 'test')")
            .bind(profile).execute(&pool).await.unwrap();
        let repo = PostgresAiReviewRuleRepository::new(pool.clone());
        let saved = repo
            .save_process(AiReviewProcessConfig {
                org_id: Some(org_id),
                repo_id: None,
                tag: "AI Review".into(),
                stages: vec![
                    AiReviewProcessStage {
                        profiles: vec![profile],
                        mode: AiReviewSequenceMode::Parallel,
                    },
                    AiReviewProcessStage {
                        profiles: vec![profile],
                        mode: AiReviewSequenceMode::Sequential,
                    },
                ],
                supervisor_profile_id: profile,
                updated_by: "tester".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            repo.list_processes(Some(org_id), None).await.unwrap(),
            vec![saved.clone()]
        );
        let updated = repo
            .save_process(AiReviewProcessConfig {
                org_id: Some(org_id),
                repo_id: None,
                tag: "AI Review".into(),
                stages: vec![AiReviewProcessStage {
                    profiles: vec![profile],
                    mode: AiReviewSequenceMode::Sequential,
                }],
                supervisor_profile_id: profile,
                updated_by: "editor".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            updated.id, saved.id,
            "editing a tag updates its process instead of creating a duplicate"
        );
        assert_eq!(updated.version, 2, "editing a process appends a version");
        assert_eq!(updated.updated_by, "editor");
        assert_eq!(
            updated.stages,
            vec![AiReviewProcessStage {
                profiles: vec![profile],
                mode: AiReviewSequenceMode::Sequential
            }]
        );
        assert_eq!(
            repo.list_processes(Some(org_id), None).await.unwrap(),
            vec![updated]
        );
        let history_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ai_review_process_history WHERE process_id = $1",
        )
        .bind(saved.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            history_count, 2,
            "each saved version leaves an audit snapshot"
        );
        assert!(
            repo.list_processes(None, Some(repo_id))
                .await
                .unwrap()
                .is_empty()
        );
    }
}
