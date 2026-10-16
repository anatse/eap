//! Durable lifecycle for one external agent execution (Pilot Track PT-1).
//!
//! An MCP session is a transport concern and can contain several independent
//! tasks. `AgentRun` is the product-level object that gives one execution a
//! stable identity and connects it to the change, task, actor and outcome.
//! Context packs and grants are nullable until their own Pilot Track slices
//! land; the run schema already has the link points so later work does not
//! need to reconstruct them from free-form provenance rows.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRunStatus {
    Created,
    Running,
    WaitingFeedback,
    WaitingHuman,
    /// agent-work-continuity task 2.6 (REQ-AWC-006): waiting on an
    /// external operation's own outcome, not a human decision -- the
    /// run's environment may already be released. A successful
    /// resolution continues through a *new* Agent Run (`resume_checkpoint`),
    /// matching how cold recovery already leaves the old run's own
    /// status untouched rather than moving it back to `Running`; this
    /// status only ever moves on to a terminal one directly.
    WaitingExternal,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl AgentRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::WaitingFeedback => "waiting_feedback",
            Self::WaitingHuman => "waiting_human",
            Self::WaitingExternal => "waiting_external",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "created" => Ok(Self::Created),
            "running" => Ok(Self::Running),
            "waiting_feedback" => Ok(Self::WaitingFeedback),
            "waiting_human" => Ok(Self::WaitingHuman),
            "waiting_external" => Ok(Self::WaitingExternal),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "timed_out" => Ok(Self::TimedOut),
            other => Err(Error::InvalidInput(format!(
                "unknown agent_run.status {other:?}"
            ))),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Created => matches!(next, Self::Running | Self::Failed | Self::Cancelled),
            Self::Running => matches!(
                next,
                Self::WaitingFeedback
                    | Self::WaitingHuman
                    | Self::WaitingExternal
                    | Self::Completed
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::WaitingFeedback => matches!(
                next,
                Self::Running | Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            Self::WaitingHuman => matches!(
                next,
                Self::Running | Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            // No path back to `Running`: a resolved wait continues
            // through a brand-new Agent Run (`resume_checkpoint`), the
            // same shape cold recovery already uses -- this run's own
            // story only ever ends, it never resumes itself.
            Self::WaitingExternal => matches!(
                next,
                Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    /// Stable agent principal slug and the exact immutable catalog version.
    pub profile_id: Option<String>,
    pub profile_version: Option<i32>,
    /// Immutable managed model deployment selected for this run. The opaque
    /// credential reference is persisted separately and never returned by run reads.
    pub deployment_id: Option<String>,
    /// Organization-scoped stable catalog identity; legacy slug remains in deployment_id.
    pub deployment_catalog_entity_id: Option<Uuid>,
    pub deployment_version: Option<i32>,
    pub model_secret_store: Option<String>,
    pub model_secret_name: Option<String>,
    pub model_secret_version: Option<i32>,
    pub status: AgentRunStatus,
    pub context_pack_id: Option<Uuid>,
    pub grant_id: Option<Uuid>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reported_cost_micros: Option<i64>,
    pub usage_source: Option<String>,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    /// REQ-ARJ-001: whether a detailed journal is written for this run. Taken from the organization's setting when the run was
    /// created and never changed afterwards.
    pub journal_enabled: bool,
    /// REQ-ARJ-006: the first entry of the journal the worker could not record; `None` when nothing is known to be missing.
    pub journal_first_missing_seq: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One row of the journal index of a run (`agent_run_journal_entry`): what an entry is and where its body is. The body is in the object
/// store under `blob_key`; `content_sha256` and `size_bytes` are those of the stored object, so a reader can refuse one that changed.
#[derive(Clone, Debug, Eq, PartialEq, sqlx::FromRow)]
pub struct JournalEntryRow {
    pub seq: i32,
    pub kind: String,
    pub round: Option<i32>,
    pub recorded_at: DateTime<Utc>,
    pub size_bytes: i32,
    pub original_size_bytes: i32,
    pub truncated: bool,
    pub content_sha256: String,
    pub blob_key: String,
}

/// The classes of REQ-ACI-011, the only ones a failure may carry. The database repeats the list in a
/// `CHECK`, so the two cannot drift apart unnoticed (a test inserts outside the list).
pub const FAILURE_CLASSES: [&str; 12] = [
    "no_edit", "invalid_call", "plan_invalid", "compile_error", "test_failed", "stuck", "unclear_task", "task_too_large", "test_not_red", "evidence_invalid", "provider_unavailable", "request_too_large",
];

/// Most bytes of a failure's data; the database bounds it the same way.
pub const MAX_FAILURE_DATA_BYTES: usize = 16 * 1024;

/// Checks a failure report before anything is stored, so a caller can refuse it while it can still
/// refuse the transition that goes with it.
pub fn validate_failure(class: &str, data: &serde_json::Value) -> Result<()> {
    if !FAILURE_CLASSES.contains(&class) {
        return Err(Error::InvalidInput(format!("unknown failure class {class:?}")));
    }
    if !data.is_object() {
        return Err(Error::InvalidInput("failure data must be a JSON object".into()));
    }
    let size = data.to_string().len();
    if size > MAX_FAILURE_DATA_BYTES {
        return Err(Error::InvalidInput(format!("failure data is {size} bytes, at most {MAX_FAILURE_DATA_BYTES} are allowed")));
    }
    Ok(())
}

/// Why one attempt failed, for the next attempt of the chain (REQ-ACI-002, REQ-ACI-011).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRunFailure {
    pub run_id: Uuid,
    pub class: String,
    pub data: serde_json::Value,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewAgentRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub profile_id: Option<String>,
    pub profile_version: Option<i32>,
    pub deployment_id: Option<String>,
    /// Organization-scoped stable catalog identity; legacy slug remains in deployment_id.
    pub deployment_catalog_entity_id: Option<Uuid>,
    pub deployment_version: Option<i32>,
    pub model_secret_store: Option<String>,
    pub model_secret_name: Option<String>,
    pub model_secret_version: Option<i32>,
}

/// `agent-run-usage-reporting` (REQ-AOBS-003): a harness's own self-report
/// of what one Agent Run cost -- the server has no way to compute this
/// itself (tokenizer, prompt caching, and tool-definition context overhead
/// are all harness-side facts it never sees). Grouped into one struct
/// rather than four more parameters on `transition`, both because
/// `clippy::too_many_arguments` would flag it and because it's one
/// logical unit: a harness either has real numbers to report or it
/// doesn't, and passing `&AgentRunUsageReport::default()` reads more
/// clearly at a call site than four `None`s.
#[derive(Debug, Clone, Default)]
pub struct AgentRunUsageReport {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reported_cost_micros: Option<i64>,
    pub usage_source: Option<String>,
}

/// One durable usage observation for one outbound request. Partial token counts are retained but marked unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentTokenUsageEvent {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: RepoId,
    pub agent_run_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub is_unknown: bool,
    pub request_state: String,
    pub request_outcome: String,
    pub reserved_tokens: i64,
    pub estimated_input_tokens: i64,
    pub server_recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewDeploymentTokenUsageEvent {
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: RepoId,
    pub agent_run_id: Uuid,
    pub subject: String,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub request_outcome: String,
}

#[derive(Debug, Clone)]
pub struct NewDeploymentTokenUsageAdmission {
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: RepoId,
    pub agent_run_id: Uuid,
    pub subject: String,
    pub request_key: String,
    pub origin: String,
    pub estimated_input_tokens: i64,
    pub max_output_tokens: Option<i64>,
}

// Keep the optional-cap fallback explicit; request data must not use unwrap APIs.
#[allow(clippy::manual_unwrap_or, clippy::manual_unwrap_or_default)]
fn output_cap_or_zero(max_output_tokens: Option<i64>) -> i64 {
    match max_output_tokens {
        Some(tokens) => tokens,
        None => 0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DeploymentDiagnosticUsageEvent {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub operation_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub request_state: String,
    pub reserved_tokens: i64,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub server_recorded_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct NewDeploymentDiagnosticUsageReservation {
    pub deployment_catalog_entity_id: Uuid,
    pub operation_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub reserved_tokens: i64,
}

#[derive(Debug, Clone)]
pub struct DeploymentTokenBudgetSnapshot {
    pub now: DateTime<Utc>,
    pub history_started_at: Option<DateTime<Utc>>,
    pub events: Vec<DeploymentTokenUsageEvent>,
    pub diagnostic_events: Vec<DeploymentDiagnosticUsageEvent>,
}

#[async_trait]
pub trait AgentRunRepository: Send + Sync {
    async fn create(&self, run: NewAgentRun) -> Result<AgentRun>;
    async fn set_grant_id(&self, id: Uuid, subject: &str, grant_id: Uuid) -> Result<AgentRun>;
    async fn set_context_pack_id(&self, id: Uuid, subject: &str, context_pack_id: Uuid) -> Result<AgentRun>;
    async fn get(&self, id: Uuid) -> Result<AgentRun>;
    async fn list_for_repo(&self, repo_id: RepoId, limit: i64) -> Result<Vec<AgentRun>>;
    /// The journal index of a run after `after_seq`, oldest first, at most `limit` rows (REQ-ARJ-005).
    async fn journal_entries(&self, run_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<JournalEntryRow>>;
    /// `usage`'s own fields `COALESCE` onto the run the same way
    /// `summary`/`outcome` already do -- a later transition that doesn't
    /// report usage must not erase an earlier one that did, since final
    /// numbers are typically only known at the run's own terminal
    /// transition, not every intermediate one.
    async fn transition(
        &self,
        id: Uuid,
        subject: &str,
        next: AgentRunStatus,
        summary: Option<&str>,
        outcome: Option<&str>,
        usage: &AgentRunUsageReport,
    ) -> Result<AgentRun>;
    /// Records why a `failed` run failed. One failure per run: a second report is a `Conflict`
    /// and does not overwrite the first. `class` must be one of [`FAILURE_CLASSES`] and `data` a
    /// JSON object of at most [`MAX_FAILURE_DATA_BYTES`] -- structured evidence, never free text.
    async fn record_failure(&self, run_id: Uuid, subject: &str, class: &str, data: &serde_json::Value) -> Result<AgentRunFailure>;
    async fn failure_of(&self, run_id: Uuid) -> Result<Option<AgentRunFailure>>;
    async fn record_deployment_usage(
        &self,
        event: NewDeploymentTokenUsageEvent,
    ) -> Result<(DeploymentTokenUsageEvent, bool)>;
    async fn mark_unreported_model_requests_unknown(&self, run_id: Uuid) -> Result<()>;
    async fn admit_deployment_usage_request(
        &self,
        request: NewDeploymentTokenUsageAdmission,
        token_limit: Option<i64>,
        window_seconds: Option<i64>,
    ) -> Result<Option<(DeploymentTokenUsageEvent, bool)>>;
    async fn admit_diagnostic_usage_request(&self, request: NewDeploymentDiagnosticUsageReservation, token_limit: Option<i64>, window_seconds: Option<i64>) -> Result<bool>;
    async fn record_diagnostic_usage(&self, deployment_id: Uuid, request_key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<DeploymentDiagnosticUsageEvent>;
    async fn deployment_usage_window(
        &self,
        deployment_id: Uuid,
        window_seconds: i64,
    ) -> Result<DeploymentTokenBudgetSnapshot>;
    async fn deployment_usage_history_started_at(&self, deployment_id: Uuid) -> Result<Option<DateTime<Utc>>>;
    /// REQ-PLW-017: what the shared breaker of the deployment says about one new model request, under the per-deployment lock. A
    /// deployment whose current version has no setting, or whose breaker is closed, lets it through. While the breaker is open it
    /// refuses until the cooldown ends. After that exactly one request holds the probe permit (this call issues it, for
    /// `PROBE_PERMIT_SECONDS`, and holds the dispatcher off meanwhile); the others are refused until the permit ends.
    async fn breaker_gate(&self, deployment_id: Uuid, request_key: &str, run_id: Uuid) -> Result<BreakerGate>;
    /// The request that holds the probe permit never reached the model (the budget refused it): the permit goes back.
    async fn release_breaker_probe(&self, deployment_id: Uuid, request_key: &str) -> Result<()>;
}

pub struct PostgresAgentRunRepository {
    pool: PgPool,
}

async fn managed_deployment_is_bound_to_run(
    pool: &PgPool,
    run_id: Uuid,
    repo_id: RepoId,
    subject: &str,
    deployment_id: Uuid,
    origin: &str,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM agent_run r
             WHERE r.id = $1 AND r.repo_id = $2 AND r.subject = $3
               AND r.status IN ('created', 'running')
               AND (
                    (r.deployment_catalog_entity_id = $4 AND $5 NOT IN ('advisor-plan', 'advisor-failure'))
                    OR (r.advisor_deployment_catalog_entity_id = $4 AND $5 IN ('advisor-plan', 'advisor-failure'))
               )
        )",
    )
    .bind(run_id)
    .bind(repo_id.as_uuid())
    .bind(subject)
    .bind(deployment_id)
    .bind(origin)
    .fetch_one(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to validate managed model deployment binding: {error}")))
}
/// How long the probe permit of a half-open breaker lives, and with it the longest the probe request may run: the worker cuts the
/// request off at this deadline and reports a temporary failure. Fixed by the user's choice of 2026-10-15.
pub const PROBE_PERMIT_SECONDS: u64 = 300;

/// What the breaker of a deployment says about one new model request (see [`AgentRunRepository::breaker_gate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakerGate {
    /// No breaker, or a closed one.
    Closed,
    /// The request holds the probe permit: the only one the provider is asked while the breaker is half open.
    Probe { deadline_seconds: u64 },
    /// The breaker is open, or another request holds the permit; nothing is reserved. Until when it refuses.
    Refused { retry_at: DateTime<Utc> },
}

/// Pauses the deployment through the existing `model_deployment_pause` for `seconds`, never shortening a longer pause.
async fn pause_for_breaker(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid, run_id: Uuid, seconds: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source, set_by_run_id)
         VALUES ($1, now() + ($2::bigint * interval '1 second'), 'circuit_breaker', $3)
         ON CONFLICT (deployment_catalog_entity_id) DO UPDATE SET
             paused_until = GREATEST(model_deployment_pause.paused_until, EXCLUDED.paused_until),
             limit_source = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN EXCLUDED.limit_source ELSE model_deployment_pause.limit_source END,
             set_by_run_id = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN EXCLUDED.set_by_run_id ELSE model_deployment_pause.set_by_run_id END,
             lifted_by = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN NULL ELSE model_deployment_pause.lifted_by END,
             lifted_at = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN NULL ELSE model_deployment_pause.lifted_at END,
             updated_at = now()",
    ).bind(deployment_id).bind(seconds).bind(run_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    Ok(())
}

/// Ends a pause that the breaker itself holds; a longer pause of the provider's own reset time or of the budget stays.
async fn end_breaker_pause(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE model_deployment_pause SET paused_until = now(), updated_at = now() WHERE deployment_catalog_entity_id = $1 AND limit_source = 'circuit_breaker' AND paused_until > now()")
        .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    Ok(())
}

/// Opens the breaker (a new generation) for the cooldown and pauses the deployment for as long.
async fn open_breaker(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid, run_id: Uuid, cooldown_seconds: i64) -> Result<()> {
    sqlx::query(
        "UPDATE model_deployment_breaker SET state = 'open', consecutive_failures = 0, generation = generation + 1, opened_at = now(),
                cooldown_until = now() + ($2::bigint * interval '1 second'), probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
          WHERE deployment_catalog_entity_id = $1",
    ).bind(deployment_id).bind(cooldown_seconds).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    // The pause of a probe that just failed (up to its permit) must not outlast the cooldown that now applies.
    end_breaker_pause(tx, deployment_id).await?;
    pause_for_breaker(tx, deployment_id, run_id, cooldown_seconds).await
}

/// REQ-PLW-017: counts the outcome of one finalized model request in the shared breaker of its deployment. The thresholds are read
/// from the current version of the deployment, and a deployment without the setting has no breaker.
///
/// Closed: only a transient failure raises the series and only a success clears it; a permanent failure and an unknown outcome
/// change nothing. At the threshold the breaker opens and the deployment is paused through the existing `model_deployment_pause`
/// until the cooldown ends, without shortening a longer pause.
///
/// Half open: only the answer of the request that holds the probe permit counts. A success closes the breaker (a new generation, the
/// pause it held ends), a temporary failure opens it again for a full cooldown, and an answer that says nothing about the provider
/// (a permanent failure, an unknown outcome) gives the permit back.
///
/// A request admitted under an older generation, or while the breaker is open, is ignored: a late answer must not heal or
/// re-open a breaker that moved on.
async fn apply_breaker_outcome(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid, run_id: Uuid, request_key: &str, admitted_generation: i64, outcome: &str) -> Result<()> {
    let settings: Option<(i64, i64)> = sqlx::query_as(
        "SELECT (v.body->'provider_circuit_breaker'->>'failure_threshold')::bigint, (v.body->'provider_circuit_breaker'->>'cooldown_seconds')::bigint
           FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
          WHERE e.id = $1 AND jsonb_typeof(v.body->'provider_circuit_breaker') = 'object'",
    ).bind(deployment_id).fetch_optional(&mut **tx).await.map_err(|error| Error::Other(format!("failed to read the circuit breaker setting: {error}")))?;
    let Some((threshold, cooldown_seconds)) = settings else { return Ok(()) };
    sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    let (state, failures, generation, probe_key): (String, i32, i64, Option<String>) = sqlx::query_as(
        "SELECT state, consecutive_failures, generation, probe_request_key FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1 FOR UPDATE",
    ).bind(deployment_id).fetch_one(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    if generation != admitted_generation {
        return Ok(());
    }
    match (state.as_str(), outcome) {
        ("half_open", _) if probe_key.as_deref() == Some(request_key) => match outcome {
            "success" => {
                sqlx::query(
                    "UPDATE model_deployment_breaker SET state = 'closed', consecutive_failures = 0, generation = generation + 1, cooldown_until = NULL,
                            probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
                      WHERE deployment_catalog_entity_id = $1",
                ).bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
                end_breaker_pause(tx, deployment_id).await
            }
            "transient_failure" => open_breaker(tx, deployment_id, run_id, cooldown_seconds).await,
            _ => {
                sqlx::query("UPDATE model_deployment_breaker SET probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now() WHERE deployment_catalog_entity_id = $1")
                    .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
                end_breaker_pause(tx, deployment_id).await
            }
        },
        ("closed", "success") => {
            if failures > 0 {
                sqlx::query("UPDATE model_deployment_breaker SET consecutive_failures = 0, updated_at = now() WHERE deployment_catalog_entity_id = $1")
                    .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
            }
            Ok(())
        }
        ("closed", "transient_failure") if i64::from(failures) + 1 < threshold => {
            sqlx::query("UPDATE model_deployment_breaker SET consecutive_failures = consecutive_failures + 1, updated_at = now() WHERE deployment_catalog_entity_id = $1")
                .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
            Ok(())
        }
        ("closed", "transient_failure") => open_breaker(tx, deployment_id, run_id, cooldown_seconds).await,
        _ => Ok(()),
    }
}

impl PostgresAgentRunRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    repo_id: Uuid,
    system_id: Option<Uuid>,
    spec_change_id: Option<Uuid>,
    agent_task_id: Option<Uuid>,
    repository_change_id: Option<Uuid>,
    parent_run_id: Option<Uuid>,
    subject: String,
    token_kind: String,
    harness: String,
    provider: Option<String>,
    model_id: Option<String>,
    profile_id: Option<String>,
    profile_version: Option<i32>,
    deployment_id: Option<String>,
    deployment_catalog_entity_id: Option<Uuid>,
    deployment_version: Option<i32>,
    model_secret_store: Option<String>,
    model_secret_name: Option<String>,
    model_secret_version: Option<i32>,
    status: String,
    context_pack_id: Option<Uuid>,
    grant_id: Option<Uuid>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    reported_cost_micros: Option<i64>,
    usage_source: Option<String>,
    outcome: Option<String>,
    summary: Option<String>,
    journal_enabled: bool,
    journal_first_missing_seq: Option<i32>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const RUN_COLUMNS: &str = "id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, provider, model_id, profile_id, profile_version, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, status, context_pack_id, grant_id, started_at, finished_at, input_tokens, output_tokens, reported_cost_micros, usage_source, outcome, summary, journal_enabled, journal_first_missing_seq, created_at, updated_at";

fn row_to_run(row: Row) -> Result<AgentRun> {
    Ok(AgentRun {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        system_id: row.system_id,
        spec_change_id: row.spec_change_id,
        agent_task_id: row.agent_task_id,
        repository_change_id: row.repository_change_id,
        parent_run_id: row.parent_run_id,
        subject: row.subject,
        token_kind: row.token_kind,
        harness: row.harness,
        provider: row.provider,
        model_id: row.model_id,
        profile_id: row.profile_id,
        profile_version: row.profile_version,
        deployment_id: row.deployment_id,
        deployment_catalog_entity_id: row.deployment_catalog_entity_id,
        deployment_version: row.deployment_version,
        model_secret_store: row.model_secret_store,
        model_secret_name: row.model_secret_name,
        model_secret_version: row.model_secret_version,
        status: AgentRunStatus::parse(&row.status)?,
        context_pack_id: row.context_pack_id,
        grant_id: row.grant_id,
        started_at: row.started_at,
        finished_at: row.finished_at,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        reported_cost_micros: row.reported_cost_micros,
        usage_source: row.usage_source,
        outcome: row.outcome,
        summary: row.summary,
        journal_enabled: row.journal_enabled,
        journal_first_missing_seq: row.journal_first_missing_seq,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

#[async_trait]
impl AgentRunRepository for PostgresAgentRunRepository {
    async fn create(&self, run: NewAgentRun) -> Result<AgentRun> {
        let query = format!(
            "INSERT INTO agent_run (id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, provider, model_id, profile_id, profile_version, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, journal_enabled) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, \
            COALESCE((SELECT o.agent_run_journal_enabled FROM repository r JOIN organization o ON o.id = r.org_id WHERE r.id = $2), false)) RETURNING {RUN_COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(run.id)
            .bind(run.repo_id.as_uuid())
            .bind(run.system_id)
            .bind(run.spec_change_id)
            .bind(run.agent_task_id)
            .bind(run.repository_change_id)
            .bind(run.parent_run_id)
            .bind(run.subject)
            .bind(run.token_kind)
            .bind(run.harness)
            .bind(run.provider)
            .bind(run.model_id)
            .bind(run.profile_id)
            .bind(run.profile_version)
            .bind(run.deployment_id)
            .bind(run.deployment_catalog_entity_id)
            .bind(run.deployment_version)
            .bind(run.model_secret_store)
            .bind(run.model_secret_name)
            .bind(run.model_secret_version)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(database) if database.is_unique_violation() && database.constraint() == Some("agent_run_one_managed_child_per_parent") =>
                    Error::Conflict("the parent Agent Run already has its managed continuation: a parent gets at most one managed child run".into()),
                _ => Error::Other(format!("failed to create agent run: {e}")),
            })?;
        row_to_run(row)
    }

    async fn set_grant_id(&self, id: Uuid, subject: &str, grant_id: Uuid) -> Result<AgentRun> {
        let query = format!(
            "UPDATE agent_run SET grant_id = $3, updated_at = now() WHERE id = $1 AND subject = $2 RETURNING {RUN_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(subject)
            .bind(grant_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(row.ok_or_else(|| Error::NotFound(format!("agent run {id}")))?)
    }

    async fn set_context_pack_id(&self, id: Uuid, subject: &str, context_pack_id: Uuid) -> Result<AgentRun> {
        let query = format!("UPDATE agent_run SET context_pack_id = $3, updated_at = now() WHERE id = $1 AND subject = $2 RETURNING {RUN_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(subject).bind(context_pack_id).fetch_optional(&self.pool).await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(row.ok_or_else(|| Error::NotFound(format!("agent run {id}")))?)
    }

    async fn get(&self, id: Uuid) -> Result<AgentRun> {
        let query = format!("SELECT {RUN_COLUMNS} FROM agent_run WHERE id = $1");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(row.ok_or_else(|| Error::NotFound(format!("agent run {id}")))?)
    }

    async fn journal_entries(&self, run_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<JournalEntryRow>> {
        sqlx::query_as(
            "SELECT seq, kind, round, recorded_at, size_bytes, original_size_bytes, truncated, content_sha256, blob_key
               FROM agent_run_journal_entry WHERE run_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        )
        .bind(run_id)
        .bind(after_seq.max(0))
        .bind(limit.clamp(1, 1000))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))
    }

    async fn list_for_repo(&self, repo_id: RepoId, limit: i64) -> Result<Vec<AgentRun>> {
        let query = format!("SELECT {RUN_COLUMNS} FROM agent_run WHERE repo_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(limit.clamp(1, 200))
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_run).collect()
    }

    async fn transition(
        &self,
        id: Uuid,
        subject: &str,
        next: AgentRunStatus,
        summary: Option<&str>,
        outcome: Option<&str>,
        usage: &AgentRunUsageReport,
    ) -> Result<AgentRun> {
        let current = self.get(id).await?;
        if current.subject != subject {
            return Err(Error::Forbidden(format!(
                "agent run {id} belongs to another subject"
            )));
        }
        if !current.status.can_transition_to(next) {
            return Err(Error::Conflict(format!(
                "agent run {id} cannot transition from {} to {}",
                current.status.as_str(),
                next.as_str()
            )));
        }
        let query = format!(
            "UPDATE agent_run SET status = $3, summary = COALESCE($4, summary), outcome = COALESCE($5, outcome), \
             input_tokens = COALESCE($7, input_tokens), output_tokens = COALESCE($8, output_tokens), \
             reported_cost_micros = COALESCE($9, reported_cost_micros), usage_source = COALESCE($10, usage_source), \
             started_at = CASE WHEN $3 = 'running' AND started_at IS NULL THEN now() ELSE started_at END, \
             finished_at = CASE WHEN $3 IN ('completed', 'failed', 'cancelled', 'timed_out') THEN now() ELSE finished_at END, \
             updated_at = now() WHERE id = $1 AND subject = $2 AND status = $6 RETURNING {RUN_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(subject)
            .bind(next.as_str())
            .bind(summary)
            .bind(outcome)
            .bind(current.status.as_str())
            .bind(usage.input_tokens)
            .bind(usage.output_tokens)
            .bind(usage.reported_cost_micros)
            .bind(&usage.usage_source)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(
            row.ok_or_else(|| Error::Conflict(format!("agent run {id} changed concurrently")))?,
        )
    }

    async fn record_failure(&self, run_id: Uuid, subject: &str, class: &str, data: &serde_json::Value) -> Result<AgentRunFailure> {
        validate_failure(class, data)?;
        let run = self.get(run_id).await?;
        if run.subject != subject {
            return Err(Error::Forbidden(format!("agent run {run_id} belongs to another subject")));
        }
        if run.status != AgentRunStatus::Failed {
            return Err(Error::Conflict(format!("agent run {run_id} is {}, only a failed run has a failure to record", run.status.as_str())));
        }
        let row: Option<(Uuid, String, serde_json::Value, DateTime<Utc>)> = sqlx::query_as(
            "INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, $2, $3) ON CONFLICT (run_id) DO NOTHING RETURNING run_id, class, data, recorded_at",
        )
        .bind(run_id)
        .bind(class)
        .bind(data)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        let (run_id, class, data, recorded_at) = row.ok_or_else(|| Error::Conflict(format!("agent run {run_id} already has a recorded failure")))?;
        Ok(AgentRunFailure { run_id, class, data, recorded_at })
    }

    async fn failure_of(&self, run_id: Uuid) -> Result<Option<AgentRunFailure>> {
        let row: Option<(Uuid, String, serde_json::Value, DateTime<Utc>)> =
            sqlx::query_as("SELECT run_id, class, data, recorded_at FROM agent_run_failure WHERE run_id = $1")
                .bind(run_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row.map(|(run_id, class, data, recorded_at)| AgentRunFailure { run_id, class, data, recorded_at }))
    }

    async fn record_deployment_usage(&self, event: NewDeploymentTokenUsageEvent) -> Result<(DeploymentTokenUsageEvent, bool)> {
        if event.request_key.trim().is_empty() || event.request_key.len() > 200 {
            return Err(Error::InvalidInput("request_key must contain 1 to 200 bytes".into()));
        }
        if event.origin.trim().is_empty() || event.origin.len() > 80 {
            return Err(Error::InvalidInput("origin must contain 1 to 80 bytes".into()));
        }
        if !matches!(event.request_outcome.as_str(), "success" | "transient_failure" | "permanent_failure" | "unknown") {
            return Err(Error::InvalidInput("request_outcome is invalid".into()));
        }
        if event.input_tokens.is_some_and(|tokens| tokens < 0) || event.output_tokens.is_some_and(|tokens| tokens < 0) {
            return Err(Error::InvalidInput("token counts must not be negative".into()));
        }
        let owned = managed_deployment_is_bound_to_run(&self.pool, event.agent_run_id, event.repo_id, &event.subject, event.deployment_catalog_entity_id, &event.origin).await?;
        if !owned { return Err(Error::Forbidden("usage event does not match the owned run and deployment".into())); }

        let unknown = event.input_tokens.is_none() || event.output_tokens.is_none();
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        // The same per-deployment lock as admission: the series of the breaker is counted one outcome at a time.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(event.deployment_catalog_entity_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        type UsageRow = (Uuid, Uuid, Uuid, Uuid, String, String, Option<i64>, Option<i64>, bool, String, i64, i64, Option<i64>, String, DateTime<Utc>);
        let existing: Option<UsageRow> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at \
             FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2 FOR UPDATE",
        ).bind(event.deployment_catalog_entity_id).bind(&event.request_key).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read existing deployment usage: {error}")))?;
        let (row, created) = if let Some(row) = existing {
            if row.2 != event.repo_id.as_uuid() || row.3 != event.agent_run_id || row.5 != event.origin {
                return Err(Error::Conflict("request_key was already recorded for a different request".into()));
            }
            if row.9 == "reserved" {
                let updated: UsageRow = sqlx::query_as(
                    "UPDATE deployment_token_usage_event SET input_tokens = $2, output_tokens = $3, is_unknown = $4, request_state = $5, request_outcome = $6, reserved_tokens = 0, server_recorded_at = clock_timestamp() \
                     WHERE id = $1 RETURNING id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at",
                ).bind(row.0).bind(event.input_tokens).bind(event.output_tokens).bind(unknown).bind(if unknown { "unknown" } else { "known" }).bind(&event.request_outcome)
                    .fetch_one(&mut *tx).await.map_err(|error| Error::Other(format!("failed to finalize model request usage: {error}")))?;
                // Only the first finalization of a request counts: a repeated receipt takes the branch below.
                let admitted_generation: i64 = sqlx::query_scalar("SELECT breaker_generation FROM deployment_token_usage_event WHERE id = $1")
                    .bind(updated.0).fetch_one(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
                apply_breaker_outcome(&mut tx, event.deployment_catalog_entity_id, event.agent_run_id, &event.request_key, admitted_generation, &event.request_outcome).await?;
                (updated, false)
            } else if row.6 == event.input_tokens && row.7 == event.output_tokens && row.8 == unknown
                // A resolved record keeps the outcome its unknown result was counted under, so the repeat of the late receipt that resolved it
                // (a lost acknowledgement) says `success` over a record that does not.
                && (row.13 == event.request_outcome || (event.request_outcome == "success" && row.13 != "success"))
            {
                (row, false)
            } else if row.9 == "unknown" && !unknown
                && row.6.is_none_or(|input| Some(input) == event.input_tokens) && row.7.is_none_or(|output| Some(output) == event.output_tokens)
            {
                // R6: the complete receipt of a request that was left unknown resolves that same record. Its time, its outcome and the
                // breaker are not touched: the unknown result already counted once, in the window and in the series.
                let resolved: UsageRow = sqlx::query_as(
                    "UPDATE deployment_token_usage_event SET input_tokens = $2, output_tokens = $3, is_unknown = FALSE, request_state = 'known' \
                     WHERE id = $1 RETURNING id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at",
                ).bind(row.0).bind(event.input_tokens).bind(event.output_tokens)
                    .fetch_one(&mut *tx).await.map_err(|error| Error::Other(format!("failed to resolve an unknown model request: {error}")))?;
                (resolved, false)
            } else {
                return Err(Error::Conflict("request_key was already recorded with a different payload".into()));
            }
        } else {
            return Err(Error::Forbidden("model receipt has no matching durable admission".into()));
        };
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok((DeploymentTokenUsageEvent {
            id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
            request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, is_unknown: row.8,
            request_state: row.9, request_outcome: row.13, reserved_tokens: row.10, estimated_input_tokens: row.11, server_recorded_at: row.14,
        }, created))
    }

    async fn breaker_gate(&self, deployment_id: Uuid, request_key: &str, run_id: Uuid) -> Result<BreakerGate> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(deployment_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        type GateRow = (String, Option<DateTime<Utc>>, Option<String>, Option<DateTime<Utc>>, bool, bool);
        let row: Option<GateRow> = sqlx::query_as(
            "SELECT breaker.state, breaker.cooldown_until, breaker.probe_request_key, breaker.probe_expires_at,
                    breaker.cooldown_until IS NOT NULL AND breaker.cooldown_until > now(),
                    breaker.probe_expires_at IS NOT NULL AND breaker.probe_expires_at > now()
               FROM model_deployment_breaker breaker
               JOIN catalog_entity entity ON entity.id = breaker.deployment_catalog_entity_id
               JOIN catalog_entity_version version ON version.entity_id = entity.id AND version.version = entity.current_version
              WHERE breaker.deployment_catalog_entity_id = $1 AND jsonb_typeof(version.body->'provider_circuit_breaker') = 'object'
              FOR UPDATE OF breaker",
        ).bind(deployment_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read the circuit breaker of a deployment: {error}")))?;
        let Some((state, cooldown_until, probe_key, probe_expires, cooling, permit_live)) = row else {
            tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
            return Ok(BreakerGate::Closed);
        };
        let gate = match state.as_str() {
            "open" if cooling => BreakerGate::Refused { retry_at: cooldown_until.unwrap_or_else(Utc::now) },
            "half_open" if permit_live => {
                if probe_key.as_deref() == Some(request_key) {
                    BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }
                } else {
                    BreakerGate::Refused { retry_at: probe_expires.unwrap_or_else(Utc::now) }
                }
            }
            "open" | "half_open" => {
                // The cooldown is over (or the permit of a probe that never answered ran out): this request is the probe.
                sqlx::query(
                    "UPDATE model_deployment_breaker SET state = 'half_open', probe_request_key = $2, probe_run_id = $3,
                            probe_expires_at = now() + ($4::bigint * interval '1 second'), updated_at = now()
                      WHERE deployment_catalog_entity_id = $1",
                ).bind(deployment_id).bind(request_key).bind(run_id).bind(PROBE_PERMIT_SECONDS as i64)
                    .execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
                // New Runs wait while the probe is in flight; the pause is the one the dispatcher already reads.
                pause_for_breaker(&mut tx, deployment_id, run_id, PROBE_PERMIT_SECONDS as i64).await?;
                BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }
            }
            _ => BreakerGate::Closed,
        };
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(gate)
    }

    async fn release_breaker_probe(&self, deployment_id: Uuid, request_key: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(deployment_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        let released = sqlx::query(
            "UPDATE model_deployment_breaker SET probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
              WHERE deployment_catalog_entity_id = $1 AND state = 'half_open' AND probe_request_key = $2",
        ).bind(deployment_id).bind(request_key).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        if released.rows_affected() > 0 {
            end_breaker_pause(&mut tx, deployment_id).await?;
        }
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))
    }

    async fn mark_unreported_model_requests_unknown(&self, run_id: Uuid) -> Result<()> {
        sqlx::query(
            "UPDATE deployment_token_usage_event SET request_state = 'unknown', request_outcome = 'unknown', is_unknown = TRUE, reserved_tokens = 0, server_recorded_at = clock_timestamp() \
             WHERE agent_run_id = $1 AND request_state = 'reserved'",
        )
        .bind(run_id)
        .execute(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to retain unresolved model request usage: {error}")))?;
        Ok(())
    }

    async fn admit_deployment_usage_request(
        &self,
        request: NewDeploymentTokenUsageAdmission,
        token_limit: Option<i64>,
        window_seconds: Option<i64>,
    ) -> Result<Option<(DeploymentTokenUsageEvent, bool)>> {
        if request.request_key.trim().is_empty() || request.request_key.len() > 200 || request.origin.trim().is_empty() || request.origin.len() > 80 {
            return Err(Error::InvalidInput("model request key or origin is invalid".into()));
        }
        // A response limit stands on its own (REQ-PLW-019); only a budget needs one, to know what a request can cost.
        if request.estimated_input_tokens < 0 || request.max_output_tokens.is_some_and(|tokens| tokens <= 0)
            || token_limit.is_some_and(|limit| limit <= 0) || window_seconds.is_some_and(|seconds| seconds <= 0)
            || token_limit.is_some() != window_seconds.is_some() || (token_limit.is_some() && request.max_output_tokens.is_none())
        {
            return Err(Error::InvalidInput("model request admission configuration is invalid".into()));
        }
        let owned = managed_deployment_is_bound_to_run(&self.pool, request.agent_run_id, request.repo_id, &request.subject, request.deployment_catalog_entity_id, &request.origin).await?;
        if !owned { return Err(Error::Forbidden("model request does not match the owned run and deployment".into())); }

        let reserved_tokens = request.estimated_input_tokens.saturating_add(output_cap_or_zero(request.max_output_tokens));
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(request.deployment_catalog_entity_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        type UsageRow = (Uuid, Uuid, Uuid, Uuid, String, String, Option<i64>, Option<i64>, bool, String, i64, i64, Option<i64>, String, DateTime<Utc>);
        let existing: Option<UsageRow> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at \
             FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2 FOR UPDATE",
        ).bind(request.deployment_catalog_entity_id).bind(&request.request_key).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read existing model request admission: {error}")))?;
        if let Some(row) = existing {
            if row.2 != request.repo_id.as_uuid() || row.3 != request.agent_run_id || row.5 != request.origin || row.11 != request.estimated_input_tokens {
                return Err(Error::Conflict("request_key was already admitted with a different payload".into()));
            }
            tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
            return Ok(Some((DeploymentTokenUsageEvent {
                id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
                request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, is_unknown: row.8,
                request_state: row.9, request_outcome: row.13, reserved_tokens: row.10, estimated_input_tokens: row.11, server_recorded_at: row.14,
            }, false)));
        }
        if let (Some(limit), Some(window)) = (token_limit, window_seconds) {
            let lower = chrono::Utc::now() - chrono::Duration::seconds(window);
            let output_cap = output_cap_or_zero(request.max_output_tokens);
            let (used, unknown): (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(sum(tokens), 0)::bigint, COALESCE(sum(unknown_count), 0)::bigint FROM ( \
                 SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens WHEN request_state = 'reserved' THEN CASE WHEN reserved_tokens > 0 THEN reserved_tokens ELSE estimated_input_tokens + $3::bigint END ELSE 0 END), 0)::bigint AS tokens, count(*) FILTER (WHERE request_state = 'unknown')::bigint AS unknown_count \
                   FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                 UNION ALL SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens ELSE 0 END), 0)::bigint + COALESCE(sum(CASE WHEN request_state = 'reserved' THEN reserved_tokens ELSE 0 END), 0)::bigint, \
                   count(*) FILTER (WHERE request_state = 'unknown')::bigint FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                ) usage",
            ).bind(request.deployment_catalog_entity_id).bind(lower).bind(output_cap).fetch_one(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to calculate model request capacity: {error}")))?;
            if unknown > 0 || used.saturating_add(reserved_tokens) > limit {
                tx.rollback().await.map_err(|error| Error::Other(error.to_string()))?;
                return Ok(None);
            }
        }
        let reservation = if token_limit.is_some() { reserved_tokens } else { 0 };
        let row: UsageRow = sqlx::query_as(
            "INSERT INTO deployment_token_usage_event (deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, deployment_version, breaker_generation) \
             VALUES ($1, $2, $3, $4, $5, TRUE, 'reserved', $6, $7, $8, \
                     (SELECT CASE WHEN $5 IN ('advisor-plan', 'advisor-failure') THEN advisor_deployment_version ELSE deployment_version END FROM agent_run WHERE id = $3), \
                     COALESCE((SELECT generation FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1), 0)) \
             RETURNING id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at",
        ).bind(request.deployment_catalog_entity_id).bind(request.repo_id.as_uuid()).bind(request.agent_run_id)
            .bind(&request.request_key).bind(&request.origin).bind(reservation).bind(request.estimated_input_tokens)
            .bind(request.max_output_tokens).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to persist model request admission: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(Some((DeploymentTokenUsageEvent {
            id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
            request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, is_unknown: row.8,
            request_state: row.9, request_outcome: row.13, reserved_tokens: row.10, estimated_input_tokens: row.11, server_recorded_at: row.14,
        }, true)))
    }

    async fn admit_diagnostic_usage_request(&self, request: NewDeploymentDiagnosticUsageReservation, token_limit: Option<i64>, window_seconds: Option<i64>) -> Result<bool> {
        if request.request_key.trim().is_empty() || request.request_key.len() > 200 || request.origin.trim().is_empty() || request.origin.len() > 80 {
            return Err(Error::InvalidInput("diagnostic request key or origin is invalid".into()));
        }
        if request.reserved_tokens < 0 || token_limit.is_some_and(|value| value <= 0) || window_seconds.is_some_and(|value| value <= 0) || token_limit.is_some() != window_seconds.is_some() {
            return Err(Error::InvalidInput("diagnostic budget configuration is invalid".into()));
        }
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(request.deployment_catalog_entity_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if let (Some(limit), Some(window)) = (token_limit, window_seconds) {
            let (now,): (DateTime<Utc>,) = sqlx::query_as("SELECT clock_timestamp()").fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            let lower = now - chrono::Duration::seconds(window);
            let (used, unknown): (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(sum(tokens), 0)::bigint, COALESCE(sum(unknown_count), 0)::bigint FROM ( \
                 SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens WHEN request_state = 'reserved' THEN CASE WHEN reserved_tokens > 0 THEN reserved_tokens ELSE estimated_input_tokens + COALESCE(max_output_tokens, 0) END ELSE 0 END), 0)::bigint AS tokens, count(*) FILTER (WHERE request_state = 'unknown')::bigint AS unknown_count \
                   FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                 UNION ALL SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens ELSE 0 END), 0)::bigint + COALESCE(sum(CASE WHEN request_state = 'reserved' THEN reserved_tokens ELSE 0 END), 0)::bigint, \
                   count(*) FILTER (WHERE request_state = 'unknown')::bigint FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                ) usage",
            ).bind(request.deployment_catalog_entity_id).bind(lower).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            if unknown > 0 || used.saturating_add(request.reserved_tokens) > limit {
                tx.rollback().await.map_err(|e| Error::Other(e.to_string()))?;
                return Ok(false);
            }
        }
        let inserted = sqlx::query("INSERT INTO deployment_diagnostic_usage_event (deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens) VALUES ($1, $2, $3, $4, 'reserved', $5) ON CONFLICT (deployment_catalog_entity_id, request_key) DO NOTHING")
            .bind(request.deployment_catalog_entity_id).bind(request.operation_id).bind(&request.request_key).bind(&request.origin).bind(request.reserved_tokens)
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if inserted.rows_affected() == 0 { return Err(Error::Conflict("diagnostic request key was already admitted".into())); }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(true)
    }

    async fn record_diagnostic_usage(&self, deployment_id: Uuid, request_key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<DeploymentDiagnosticUsageEvent> {
        if input_tokens.is_some_and(|value| value < 0) || output_tokens.is_some_and(|value| value < 0) { return Err(Error::InvalidInput("token counts must not be negative".into())); }
        type DiagnosticRow = (Uuid, Uuid, Uuid, String, String, String, i64, Option<i64>, Option<i64>, DateTime<Utc>, Option<DateTime<Utc>>);
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let row: Option<DiagnosticRow> = sqlx::query_as("SELECT id, deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, created_at, server_recorded_at FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2 FOR UPDATE")
            .bind(deployment_id).bind(request_key).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some(row) = row else { return Err(Error::NotFound("diagnostic request reservation not found".into())); };
        let complete = input_tokens.is_some() && output_tokens.is_some();
        let next_state = match row.5.as_str() {
            "reserved" => if complete { "known" } else { "unknown" },
            "unknown" if complete && row.7.is_none_or(|value| Some(value) == input_tokens) && row.8.is_none_or(|value| Some(value) == output_tokens) => "known",
            "unknown" if row.7 == input_tokens && row.8 == output_tokens => "unknown",
            "known" if row.7 == input_tokens && row.8 == output_tokens => "known",
            _ => return Err(Error::Conflict("diagnostic request was already reported with a different payload".into())),
        };
        let updated: DiagnosticRow = sqlx::query_as("UPDATE deployment_diagnostic_usage_event SET request_state = $2, input_tokens = $3, output_tokens = $4, server_recorded_at = COALESCE(server_recorded_at, clock_timestamp()) WHERE id = $1 RETURNING id, deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, created_at, server_recorded_at")
            .bind(row.0).bind(next_state).bind(input_tokens).bind(output_tokens).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(DeploymentDiagnosticUsageEvent { id: updated.0, deployment_catalog_entity_id: updated.1, operation_id: updated.2, request_key: updated.3, origin: updated.4, request_state: updated.5, reserved_tokens: updated.6, input_tokens: updated.7, output_tokens: updated.8, created_at: updated.9, server_recorded_at: updated.10 })
    }

    async fn deployment_usage_window(&self, deployment_id: Uuid, window_seconds: i64) -> Result<DeploymentTokenBudgetSnapshot> {
        if window_seconds <= 0 {
            return Err(Error::InvalidInput("token window must be positive".into()));
        }
        type WindowRow = (DateTime<Utc>, Option<DateTime<Utc>>, Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<bool>, Option<String>, Option<i64>, Option<i64>, Option<DateTime<Utc>>, Option<String>);
        let rows: Vec<WindowRow> = sqlx::query_as(
            "WITH clock AS (SELECT clock_timestamp() AS now) \
             SELECT clock.now, (SELECT min(recorded_at) FROM (SELECT server_recorded_at AS recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 UNION ALL SELECT COALESCE(server_recorded_at, created_at) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1) history), \
                    e.id, e.deployment_catalog_entity_id, e.repo_id, e.agent_run_id, e.request_key, e.origin, e.input_tokens, e.output_tokens, e.is_unknown, e.request_state, e.reserved_tokens, e.estimated_input_tokens, e.server_recorded_at, e.request_outcome \
             FROM clock LEFT JOIN deployment_token_usage_event e ON e.deployment_catalog_entity_id = $1 \
               AND (e.request_state = 'reserved' OR e.server_recorded_at > CASE WHEN $2::double precision >= 10000000000.0 THEN '-infinity'::timestamptz \
                 ELSE clock.now - make_interval(secs => $2::double precision) END \
               ) \
             ORDER BY e.server_recorded_at ASC"
        ).bind(deployment_id).bind(window_seconds).fetch_all(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read deployment token budget: {error}")))?;
        let first = rows.first().ok_or_else(|| Error::Other("deployment budget query returned no clock row".into()))?;
        let now = first.0;
        let history_started_at = first.1;
        let events = rows.into_iter().filter_map(|row| Some(DeploymentTokenUsageEvent {
            id: row.2?, deployment_catalog_entity_id: row.3?, repo_id: RepoId::new(row.4?),
            agent_run_id: row.5?, request_key: row.6?, origin: row.7?, input_tokens: row.8,
            output_tokens: row.9, is_unknown: row.10?, request_state: row.11?, request_outcome: row.15?,
            reserved_tokens: row.12?, estimated_input_tokens: row.13?, server_recorded_at: row.14?,
        })).collect();
        let diagnostic_events: Vec<DeploymentDiagnosticUsageEvent> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, created_at, server_recorded_at \
             FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 \
               AND (request_state = 'reserved' OR server_recorded_at > CASE WHEN $3::double precision >= 10000000000.0 THEN '-infinity'::timestamptz ELSE $2 - make_interval(secs => $3::double precision) END) \
             ORDER BY COALESCE(server_recorded_at, created_at) ASC",
        ).bind(deployment_id).bind(now).bind(window_seconds).fetch_all(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read diagnostic deployment usage: {error}")))?;
        Ok(DeploymentTokenBudgetSnapshot { now, history_started_at, events, diagnostic_events })
    }

    async fn deployment_usage_history_started_at(&self, deployment_id: Uuid) -> Result<Option<DateTime<Utc>>> {
        sqlx::query_scalar("SELECT min(recorded_at) FROM (SELECT server_recorded_at AS recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 UNION ALL SELECT COALESCE(server_recorded_at, created_at) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1) history")
            .bind(deployment_id).fetch_one(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read deployment usage history start: {error}")))
    }
}

/// stale-created-runs (REQ-SCR-001): how long a run may stay `created`, never started, before it counts as abandoned.
pub const ABANDONED_CREATED_RUN_HOURS: i64 = 24;

/// The SQL condition "the run `alias` is under way" for the checks that refuse a change while work is running (a change of the start
/// time, a return of a cancelled task, a deletion of a catalog entity). `running` always counts; `created` counts only while it is
/// younger than [`ABANDONED_CREATED_RUN_HOURS`], so a run an agent made and never started does not hold back anything forever.
/// `with_waiting_human` adds a run that waits for a person, which the catalog checks count and the task checks do not.
pub fn run_under_way_sql(alias: &str, with_waiting_human: bool) -> String {
    let waiting = if with_waiting_human { format!("{alias}.status = 'waiting_human' OR ") } else { String::new() };
    format!(
        "({waiting}{alias}.status = 'running' OR ({alias}.status = 'created' AND {alias}.created_at > now() - interval '{ABANDONED_CREATED_RUN_HOURS} hours'))"
    )
}

/// The SQL condition "the run `alias` was made, never started, and is older than the limit" -- false when there is no such run.
pub fn run_abandoned_sql(alias: &str) -> String {
    format!("COALESCE({alias}.status = 'created' AND {alias}.created_at <= now() - interval '{ABANDONED_CREATED_RUN_HOURS} hours', false)")
}

#[cfg(test)]
mod tests {
    use super::{AgentRunRepository, AgentRunStatus, AgentRunUsageReport, NewAgentRun, NewDeploymentTokenUsageEvent, PostgresAgentRunRepository};
    use common::{Error, RepoId};
    use sqlx::PgPool;
    use uuid::Uuid;

    async fn make_repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("agent-run-{id}"))
            .bind(format!("/tmp/agent-run-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    /// agent-run-journal 2.1 (REQ-ARJ-001): a run takes the organization's journal setting when it is created and keeps it; a
    /// switch mid-run changes the next run only, and a retention outside 1..365 days is refused.
    #[tokio::test]
    async fn a_run_keeps_the_journal_setting_it_was_created_with() {
        use crate::{AgentRunJournalSettings, OrganizationRepository, PostgresOrganizationRepository};
        let pool = test_support::ephemeral_db_pool().await;
        let organizations = PostgresOrganizationRepository::new(pool.clone());
        let org = common::OrgId::generate();
        organizations.create_organization(org, None, "Journal", common::OrgSlug::new(format!("journal_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = make_repo(&pool).await;
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org.as_uuid()).execute(&pool).await.unwrap();
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let new_run = |id: Uuid| NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "agent-a".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };

        let defaults = organizations.journal_settings(org).await.unwrap();
        assert_eq!(defaults, AgentRunJournalSettings { enabled: false, retention_days: 30 }, "off by default, kept 30 days");
        let before = Uuid::new_v4();
        assert!(!repository.create(new_run(before)).await.unwrap().journal_enabled);

        organizations.set_journal_settings(org, AgentRunJournalSettings { enabled: true, retention_days: 7 }).await.unwrap();
        let after = Uuid::new_v4();
        assert!(repository.create(new_run(after)).await.unwrap().journal_enabled, "the next run writes a journal");
        assert!(!repository.get(before).await.unwrap().journal_enabled, "the run created before the switch stays without one");

        organizations.set_journal_settings(org, AgentRunJournalSettings { enabled: false, retention_days: 7 }).await.unwrap();
        assert!(repository.get(after).await.unwrap().journal_enabled, "switching off mid-run does not take the journal from a run that has it");
        assert_eq!(organizations.journal_settings(org).await.unwrap().retention_days, 7);

        for days in [0, 366, -1] {
            let refused = organizations.set_journal_settings(org, AgentRunJournalSettings { enabled: true, retention_days: days }).await;
            assert!(matches!(refused, Err(Error::InvalidInput(_))), "{days} days: {refused:?}");
        }
        assert_eq!(organizations.journal_settings(org).await.unwrap().retention_days, 7, "a refused write changes nothing");
        // A repository without an organization has no setting to take: its run has no journal.
        let orphan = make_repo(&pool).await;
        let mut run = new_run(Uuid::new_v4());
        run.repo_id = orphan;
        assert!(!repository.create(run).await.unwrap().journal_enabled);
    }

    #[tokio::test]
    async fn deployment_usage_is_scoped_idempotent_and_preserves_unknown_usage() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(format!("dep-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run_id = Uuid::new_v4();
        repository.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: "codex".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key-test".into()), model_secret_version: Some(1),
        }).await.unwrap();
        let request = |request_key: &str, subject: &str, input_tokens, output_tokens| NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id,
            subject: subject.into(), request_key: request_key.into(), origin: "propose".into(), input_tokens, output_tokens,
            request_outcome: "success".into(),
        };
        for key in ["req-1", "req-2"] {
            repository.admit_deployment_usage_request(super::NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id, subject: "agent-a".into(),
                request_key: key.into(), origin: "propose".into(), estimated_input_tokens: 20, max_output_tokens: None,
            }, None, None).await.unwrap().expect("an unbudgeted model request is admitted");
        }
        let (first, created) = repository.record_deployment_usage(request("req-1", "agent-a", Some(0), Some(15))).await.unwrap();
        assert!(!created, "the admission already created the durable event");
        assert!(!first.is_unknown, "known zero input is still a complete usage report");
        let (repeat, created) = repository.record_deployment_usage(request("req-1", "agent-a", Some(0), Some(15))).await.unwrap();
        assert!(!created);
        assert_eq!(repeat.id, first.id);
        let conflict = repository.record_deployment_usage(request("req-1", "agent-a", Some(1), Some(15))).await;
        assert!(matches!(conflict, Err(Error::Conflict(_))), "conflicting retries must not overwrite usage: {conflict:?}");
        let partial = repository.record_deployment_usage(request("req-2", "agent-a", Some(12), None)).await.unwrap().0;
        assert!(partial.is_unknown);
        assert_eq!(partial.input_tokens, Some(12));
        let foreign = repository.record_deployment_usage(request("req-3", "agent-b", Some(1), Some(1))).await;
        assert!(matches!(foreign, Err(Error::Forbidden(_))));
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 2);
    }

    #[tokio::test]
    async fn a_model_receipt_without_a_durable_admission_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(format!("dep-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let repository = PostgresAgentRunRepository::new(pool);
        let run_id = Uuid::new_v4();
        repository.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();

        let receipt = repository.record_deployment_usage(NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment_id, repo_id, agent_run_id: run_id,
            subject: "agent-a".into(), request_key: "never-admitted".into(), origin: "propose".into(),
            input_tokens: Some(1), output_tokens: Some(1), request_outcome: "success".into(),
        }).await;
        assert!(matches!(receipt, Err(Error::Forbidden(_))), "a caller cannot mint model receipts without an admission: {receipt:?}");
    }

    /// plw 4.47 (REQ-PLW-017): a Run pins its advisor deployment next to its own; the advisor origins use that pin and
    /// the executor's origins use the other, in admission and in the receipt alike.
    #[tokio::test]
    async fn an_advisor_deployment_pinned_on_the_run_is_admitted_and_its_receipt_accepted() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let (executor, advisor) = (Uuid::new_v4(), Uuid::new_v4());
        for id in [executor, advisor] {
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                .bind(id).bind(org_id).bind(format!("dep-{}", id.simple())).execute(&pool).await.unwrap();
        }
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run_id = Uuid::new_v4();
        repository.create(NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
            deployment_catalog_entity_id: Some(executor), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        sqlx::query("UPDATE agent_run SET advisor_deployment_catalog_entity_id = $2, advisor_deployment_version = 1 WHERE id = $1")
            .bind(run_id).bind(advisor).execute(&pool).await.unwrap();

        let admission = |deployment: Uuid, key: &str, origin: &str| super::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: "agent-a".into(),
            request_key: key.into(), origin: origin.into(), estimated_input_tokens: 5, max_output_tokens: None,
        };
        let refused = repository.admit_deployment_usage_request(admission(advisor, "advisor-as-executor", "coding"), None, None).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "the advisor deployment is not the executor's: {refused:?}");
        let refused = repository.admit_deployment_usage_request(admission(executor, "executor-as-advisor", "advisor-plan"), None, None).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "the executor deployment is not the advisor's: {refused:?}");

        repository.admit_deployment_usage_request(admission(advisor, "advisor-1", "advisor-plan"), None, None).await.unwrap().expect("the pinned advisor request is admitted");
        let (receipt, created) = repository.record_deployment_usage(NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: advisor, repo_id, agent_run_id: run_id, subject: "agent-a".into(),
            request_key: "advisor-1".into(), origin: "advisor-plan".into(), input_tokens: Some(3), output_tokens: Some(2),
            request_outcome: "transient_failure".into(),
        }).await.unwrap();
        assert!(!created, "the receipt finalizes the admitted request");
        assert_eq!(receipt.request_outcome, "transient_failure");
    }

    struct BreakerFixture {
        pool: PgPool,
        repository: PostgresAgentRunRepository,
        repo_id: RepoId,
        deployment: Uuid,
        run_id: Uuid,
    }

    impl BreakerFixture {
        /// A Run pinned to a deployment (version 1) whose body holds `breaker` when it is given.
        async fn new(breaker: Option<serde_json::Value>) -> Self {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let org_id = Uuid::new_v4();
            let org_slug = format!("org_{}", org_id.simple());
            sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
                .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
            sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
            let deployment = Uuid::new_v4();
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                .bind(deployment).bind(org_id).bind(format!("dep-{}", deployment.simple())).execute(&pool).await.unwrap();
            let fixture = Self { repository: PostgresAgentRunRepository::new(pool.clone()), pool, repo_id, deployment, run_id: Uuid::new_v4() };
            fixture.set_version(1, breaker).await;
            fixture.repository.create(NewAgentRun {
                id: fixture.run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
                repository_change_id: None, parent_run_id: None, subject: "agent-a".into(),
                token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None,
                profile_id: None, profile_version: None, deployment_id: Some("dep-test".into()),
                deployment_catalog_entity_id: Some(deployment), deployment_version: Some(1),
                model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
            }).await.unwrap();
            fixture
        }

        /// Writes `version` of the deployment (the current one) with the given breaker setting.
        async fn set_version(&self, version: i32, breaker: Option<serde_json::Value>) {
            let mut body = serde_json::json!({"model_id": "m"});
            if let Some(breaker) = breaker { body["provider_circuit_breaker"] = breaker; }
            sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, $2, $3, 'test')")
                .bind(self.deployment).bind(version).bind(body).execute(&self.pool).await.unwrap();
            sqlx::query("UPDATE catalog_entity SET current_version = $2 WHERE id = $1").bind(self.deployment).bind(version).execute(&self.pool).await.unwrap();
        }

        async fn admit(&self, key: &str) {
            self.repository.admit_deployment_usage_request(super::NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: self.deployment, repo_id: self.repo_id, agent_run_id: self.run_id, subject: "agent-a".into(),
                request_key: key.into(), origin: "coding".into(), estimated_input_tokens: 5, max_output_tokens: None,
            }, None, None).await.unwrap().expect("admitted");
        }

        async fn receipt(&self, key: &str, outcome: &str) -> bool {
            self.repository.record_deployment_usage(NewDeploymentTokenUsageEvent {
                deployment_catalog_entity_id: self.deployment, repo_id: self.repo_id, agent_run_id: self.run_id, subject: "agent-a".into(),
                request_key: key.into(), origin: "coding".into(), input_tokens: Some(1), output_tokens: Some(1), request_outcome: outcome.into(),
            }).await.unwrap().1
        }

        /// Admits and reports one request.
        async fn request(&self, key: &str, outcome: &str) {
            self.admit(key).await;
            self.receipt(key, outcome).await;
        }

        /// `(state, consecutive_failures, generation)` of the breaker, when there is a row.
        async fn breaker(&self) -> Option<(String, i32, i64)> {
            sqlx::query_as("SELECT state, consecutive_failures, generation FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1")
                .bind(self.deployment).fetch_optional(&self.pool).await.unwrap()
        }

        /// Seconds until the pause of the deployment ends, and its source.
        async fn pause(&self) -> Option<(f64, String)> {
            sqlx::query_as("SELECT EXTRACT(EPOCH FROM (paused_until - now()))::float8, limit_source FROM model_deployment_pause WHERE deployment_catalog_entity_id = $1")
                .bind(self.deployment).fetch_optional(&self.pool).await.unwrap()
        }
    }

    /// plw 4.48 (REQ-PLW-017): transient failures in a row open the breaker of the deployment at its threshold and pause the
    /// deployment for the cooldown; a success clears the series; a permanent failure, an unknown outcome and a repeated receipt count
    /// nothing; a deployment without the setting has no breaker state at all.
    #[tokio::test]
    async fn transient_failures_in_a_row_open_the_breaker_and_pause_the_deployment() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 3, "cooldown_seconds": 300}))).await;
        f.request("a", "transient_failure").await;
        f.request("b", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 2, 0)));
        f.request("ok", "success").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 0)), "a success clears the series");

        f.request("c", "transient_failure").await;
        f.request("perm", "permanent_failure").await;
        f.request("d", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 2, 0)), "a permanent failure neither raises nor clears the series");
        f.admit("e").await;
        assert!(!f.receipt("e", "transient_failure").await);
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "the third transient failure opens the breaker");
        let (left, source) = f.pause().await.expect("the open breaker pauses the deployment");
        assert!((290.0..=300.0).contains(&left) && source == "circuit_breaker", "paused for the cooldown: {left} s, {source}");

        f.receipt("e", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "a repeated receipt counts nothing");

        let off = BreakerFixture::new(None).await;
        for key in ["x", "y", "z", "w"] { off.request(key, "transient_failure").await; }
        assert_eq!((off.breaker().await, off.pause().await.map(|pause| pause.1)), (None, None), "no setting, no breaker");
    }

    /// plw 4.48: a receipt of a request admitted before the breaker opened, or while it is not closed, changes nothing; the threshold
    /// is read from the current version of the deployment while the receipt keeps the version pinned on the Run; an open breaker never
    /// shortens a longer pause that was already there.
    #[tokio::test]
    async fn a_late_receipt_cannot_move_a_breaker_that_has_moved_on() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 5, "cooldown_seconds": 60}))).await;
        f.admit("late-success").await;
        f.admit("late-failure").await;
        f.admit("late-after-close").await;
        f.set_version(2, Some(serde_json::json!({"failure_threshold": 2, "cooldown_seconds": 600}))).await;
        f.request("a", "transient_failure").await;
        f.request("b", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "the threshold of the current version (2), not the Run's pinned version (5)");
        let (left, _) = f.pause().await.unwrap();
        assert!((590.0..=600.0).contains(&left), "the cooldown of the current version: {left} s");

        f.receipt("late-success", "success").await;
        f.receipt("late-failure", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 1)), "late receipts of the older generation change nothing");
        // The breaker closes again at a newer generation (the probe of a later slice does this): the answer of a request admitted
        // under the old generation still counts for nothing, a request admitted under the new one does.
        sqlx::query("UPDATE model_deployment_breaker SET state = 'closed', generation = 2 WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        f.receipt("late-after-close", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 2)), "an answer admitted under generation 0 does not raise the series of generation 2");
        f.request("fresh", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 1, 2)), "a request admitted under the current generation counts");
        let pinned: Vec<(Option<i32>, i64)> = sqlx::query_as("SELECT deployment_version, breaker_generation FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY request_key")
            .bind(f.deployment).fetch_all(&f.pool).await.unwrap();
        assert_eq!(pinned, vec![(Some(1), 0), (Some(1), 0), (Some(1), 2), (Some(1), 0), (Some(1), 0), (Some(1), 0)], "every receipt keeps the version pinned on the Run and the generation it was admitted under");

        let longer = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 30}))).await;
        sqlx::query("INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source) VALUES ($1, now() + interval '1 hour', 'provider_header')")
            .bind(longer.deployment).execute(&longer.pool).await.unwrap();
        longer.request("a", "transient_failure").await;
        let (left, source) = longer.pause().await.unwrap();
        assert!(left > 3000.0 && source == "provider_header", "the provider's longer pause stays as it was: {left} s, {source}");
    }

    use super::{BreakerGate, PROBE_PERMIT_SECONDS};

    impl BreakerFixture {
        async fn gate(&self, key: &str) -> BreakerGate {
            self.repository.breaker_gate(self.deployment, key, self.run_id).await.unwrap()
        }

        /// `(state, generation, probe_request_key)` of the breaker.
        async fn probe_state(&self) -> (String, i64, Option<String>) {
            sqlx::query_as("SELECT state, generation, probe_request_key FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1")
                .bind(self.deployment).fetch_one(&self.pool).await.unwrap()
        }

        /// Opens the breaker through the series, then lets its cooldown run out.
        async fn open_and_cool_down(&self) {
            self.request("opening", "transient_failure").await;
            assert_eq!(self.breaker().await.map(|breaker| breaker.0), Some("open".to_owned()));
            sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(self.deployment).execute(&self.pool).await.unwrap();
        }
    }

    fn seconds_until(moment: chrono::DateTime<chrono::Utc>) -> i64 {
        (moment - chrono::Utc::now()).num_seconds()
    }

    /// plw 4.48 (REQ-PLW-017): the breaker refuses only while it is open, until the end of the cooldown, and only while the current
    /// version of the deployment has the setting; after the cooldown exactly one request holds the probe permit.
    #[tokio::test]
    async fn an_open_breaker_refuses_until_its_cooldown_ends_and_then_lets_exactly_one_probe_through() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 120}))).await;
        assert_eq!(f.gate("before").await, BreakerGate::Closed, "a closed breaker refuses nothing");
        f.request("a", "transient_failure").await;
        let BreakerGate::Refused { retry_at } = f.gate("during").await else { panic!("the open breaker refuses") };
        assert!((110..=120).contains(&seconds_until(retry_at)), "until the end of the cooldown: {} s", seconds_until(retry_at));

        f.set_version(2, None).await;
        assert_eq!(f.gate("no-setting").await, BreakerGate::Closed, "a version without the setting has no breaker");
        f.set_version(3, Some(serde_json::json!({"failure_threshold": 4, "cooldown_seconds": 10}))).await;
        assert!(matches!(f.gate("shared").await, BreakerGate::Refused { .. }), "the breaker is shared by every version");

        sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        assert_eq!(f.gate("probe").await, BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }, "the first request after the cooldown is the probe");
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, Some("probe".into())));
        let BreakerGate::Refused { retry_at } = f.gate("second").await else { panic!("a second request is refused while the probe is out") };
        assert!(seconds_until(retry_at) > 280, "until the permit ends: {} s", seconds_until(retry_at));
        assert_eq!(f.gate("probe").await, BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }, "the same request asking again keeps its permit");
        let (left, source) = f.pause().await.expect("the deployment waits while the probe is out");
        assert!(left > 280.0 && source == "circuit_breaker", "new Runs wait for the probe: {left} s, {source}");
    }

    /// plw 4.48: the answer of the probe decides: success closes the breaker (a new generation) and ends its pause, a temporary failure
    /// opens it again for a whole cooldown; the answer of any other request, or of an older generation, decides nothing.
    #[tokio::test]
    async fn the_probe_answer_closes_or_reopens_the_breaker_and_nothing_else_does() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 120}))).await;
        f.admit("bystander").await;
        f.open_and_cool_down().await;
        assert!(matches!(f.gate("probe-1").await, BreakerGate::Probe { .. }));
        f.admit("probe-1").await;
        f.admit("straggler").await;
        f.admit("same-generation").await;
        f.receipt("bystander", "success").await;
        f.receipt("same-generation", "success").await;
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, Some("probe-1".into())), "a request that is not the probe decides nothing, even one admitted under the same generation");

        f.receipt("probe-1", "transient_failure").await;
        assert_eq!(f.breaker().await, Some(("open".into(), 0, 2)), "a temporary failure of the probe opens the breaker again");
        let (left, _) = f.pause().await.unwrap();
        assert!((110.0..=120.0).contains(&left), "for a whole cooldown: {left} s");
        assert!(matches!(f.gate("after-reopen").await, BreakerGate::Refused { .. }));

        sqlx::query("UPDATE model_deployment_breaker SET cooldown_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        assert!(matches!(f.gate("probe-2").await, BreakerGate::Probe { .. }));
        f.admit("probe-2").await;
        f.receipt("straggler", "success").await;
        assert_eq!(f.probe_state().await.0, "half_open", "the answer of a request of an older generation decides nothing");
        f.receipt("probe-2", "success").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 3)), "a success of the probe closes the breaker in a new generation");
        assert_eq!(f.gate("after-close").await, BreakerGate::Closed);
        let ended = f.pause().await.map_or(0.0, |pause| pause.0);
        assert!(ended <= 0.5, "the pause the breaker held ends with it: {ended} s");
        f.receipt("probe-2", "success").await;
        assert_eq!(f.breaker().await, Some(("closed".into(), 0, 3)), "a repeated receipt of the probe changes nothing");
    }

    /// plw 4.48: a probe whose answer never comes is fenced by the expiry of its permit: the next request gets a new permit at once, and
    /// the late answer of the lost probe cannot close the breaker. A probe that cannot say anything about the provider (a permanent
    /// failure) and a probe the budget refused give their permit back.
    #[tokio::test]
    async fn a_lost_probe_is_fenced_by_its_permit_and_an_answerless_probe_gives_the_permit_back() {
        let f = BreakerFixture::new(Some(serde_json::json!({"failure_threshold": 1, "cooldown_seconds": 120}))).await;
        f.open_and_cool_down().await;
        assert!(matches!(f.gate("lost").await, BreakerGate::Probe { .. }));
        f.admit("lost").await;
        assert!(matches!(f.gate("other").await, BreakerGate::Refused { .. }), "while the permit lives nobody else is asked");
        sqlx::query("UPDATE model_deployment_breaker SET probe_expires_at = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(f.deployment).execute(&f.pool).await.unwrap();
        assert_eq!(f.gate("fresh").await, BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }, "after the expiry the next request is the probe, without a new cooldown");
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, Some("fresh".into())));
        f.receipt("lost", "success").await;
        assert_eq!(f.probe_state().await.0, "half_open", "the late answer of the lost probe cannot close the breaker");

        f.admit("fresh").await;
        f.receipt("fresh", "permanent_failure").await;
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, None), "a permanent failure says nothing about the provider: the permit goes back");
        assert!(matches!(f.gate("third").await, BreakerGate::Probe { .. }));

        f.repository.release_breaker_probe(f.deployment, "third").await.unwrap();
        assert_eq!(f.probe_state().await, ("half_open".into(), 1, None), "a probe the budget refused gives the permit back");
        let left = f.pause().await.map_or(0.0, |pause| pause.0);
        assert!(left <= 0.5, "and the dispatcher is let go: {left} s");
        f.repository.release_breaker_probe(f.deployment, "not-the-holder").await.unwrap();
        assert!(matches!(f.gate("fourth").await, BreakerGate::Probe { .. }), "a request that does not hold the permit cannot give it back");
    }

    /// plw 4.49 (REQ-PLW-018, D18): one parent Run gets at most one managed child; the refusal is a conflict, not a server error. Runs
    /// driven by hand (another harness) keep any number of children, as the stand's history has.
    #[tokio::test]
    async fn a_parent_run_gets_at_most_one_managed_child() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run = |parent: Option<Uuid>, harness: &str| NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: parent, subject: "agent-a".into(),
            token_kind: "agent".into(), harness: harness.into(), provider: None, model_id: None,
            profile_id: None, profile_version: None, deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        let parent = repository.create(run(None, "managed")).await.unwrap();
        let first = repository.create(run(Some(parent.id), "managed")).await.unwrap();
        let second = repository.create(run(Some(parent.id), "managed")).await;
        assert!(matches!(second, Err(Error::Conflict(_))), "a second managed child of one parent is refused as a conflict: {second:?}");
        // The child is itself a parent of one continuation, and another parent is not affected.
        repository.create(run(Some(first.id), "managed")).await.unwrap();
        let other = repository.create(run(None, "managed")).await.unwrap();
        repository.create(run(Some(other.id), "managed")).await.unwrap();
        // Runs of another harness keep the lineage they always had.
        let by_hand = repository.create(run(None, "codex")).await.unwrap();
        repository.create(run(Some(by_hand.id), "codex")).await.unwrap();
        repository.create(run(Some(by_hand.id), "codex")).await.unwrap();
        repository.create(run(Some(parent.id), "codex")).await.unwrap();
    }

    async fn failed_run(repository: &PostgresAgentRunRepository, repo_id: RepoId, subject: &str) -> Uuid {
        let id = Uuid::new_v4();
        repository
            .create(NewAgentRun {
                id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
                subject: subject.to_owned(), token_kind: "agent".to_owned(), harness: "claude".to_owned(), provider: None, model_id: None,
                profile_id: None, profile_version: None, deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
                model_secret_store: None, model_secret_name: None, model_secret_version: None,
            })
            .await
            .unwrap();
        repository.transition(id, subject, AgentRunStatus::Failed, Some("boom"), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
        id
    }

    /// agent-coding-iteration REQ-ACI-011: a failed attempt has exactly one class from the fixed list,
    /// with data (not free text) for the next attempt.
    #[tokio::test]
    async fn a_failed_run_keeps_one_typed_failure_that_reads_back() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run_id = failed_run(&repository, repo_id, "agent-a").await;
        assert_eq!(repository.failure_of(run_id).await.unwrap(), None, "no failure before one is recorded");

        let data = serde_json::json!({"stage": "verify", "output": "error[E0308]: mismatched types"});
        let recorded = repository.record_failure(run_id, "agent-a", "compile_error", &data).await.unwrap();
        assert_eq!((recorded.run_id, recorded.class.as_str(), &recorded.data), (run_id, "compile_error", &data));
        assert_eq!(repository.failure_of(run_id).await.unwrap().unwrap().data, data);

        // One failure per run: a second report does not overwrite the first.
        let again = repository.record_failure(run_id, "agent-a", "test_failed", &serde_json::json!({})).await;
        assert!(matches!(again, Err(Error::Conflict(_))), "{again:?}");
        assert_eq!(repository.failure_of(run_id).await.unwrap().unwrap().class, "compile_error");
    }

    /// The code's list and the database's `CHECK` are one list: every class the code accepts is
    /// stored, including those of the evidence test (REQ-ACI-011, REQ-ACI-015).
    #[tokio::test]
    async fn every_class_the_code_accepts_the_database_stores() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool.clone());
        assert!(super::FAILURE_CLASSES.contains(&"test_not_red") && super::FAILURE_CLASSES.contains(&"evidence_invalid") && super::FAILURE_CLASSES.contains(&"provider_unavailable"));
        for class in super::FAILURE_CLASSES {
            let run_id = failed_run(&repository, repo_id, "agent-a").await;
            let recorded = repository.record_failure(run_id, "agent-a", class, &serde_json::json!({})).await;
            assert!(recorded.is_ok(), "{class}: {recorded:?}");
        }
    }

    #[tokio::test]
    async fn a_failure_needs_a_known_class_a_failed_run_and_its_own_subject() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let run_id = failed_run(&repository, repo_id, "agent-a").await;

        let unknown = repository.record_failure(run_id, "agent-a", "the_model_was_sad", &serde_json::json!({})).await;
        assert!(matches!(unknown, Err(Error::InvalidInput(_))), "{unknown:?}");
        let foreign = repository.record_failure(run_id, "agent-b", "no_edit", &serde_json::json!({})).await;
        assert!(matches!(foreign, Err(Error::Forbidden(_))), "{foreign:?}");
        let too_big = repository.record_failure(run_id, "agent-a", "no_edit", &serde_json::json!({"output": "x".repeat(20_000)})).await;
        assert!(matches!(too_big, Err(Error::InvalidInput(_))), "{too_big:?}");
        let not_an_object = repository.record_failure(run_id, "agent-a", "no_edit", &serde_json::json!("free text")).await;
        assert!(matches!(not_an_object, Err(Error::InvalidInput(_))), "{not_an_object:?}");
        assert_eq!(repository.failure_of(run_id).await.unwrap(), None, "nothing was stored by the refused reports");

        // The database itself refuses a class outside the list, whatever the code above does.
        let raw = sqlx::query("INSERT INTO agent_run_failure (run_id, class) VALUES ($1, 'whatever')").bind(run_id).execute(&pool).await;
        assert!(raw.is_err(), "the CHECK on class must hold at the database");

        // A run that has not failed has nothing to classify.
        let live = Uuid::new_v4();
        repository
            .create(NewAgentRun {
                id: live, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
                subject: "agent-a".to_owned(), token_kind: "agent".to_owned(), harness: "claude".to_owned(), provider: None, model_id: None,
                profile_id: None, profile_version: None, deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
                model_secret_store: None, model_secret_name: None, model_secret_version: None,
            })
            .await
            .unwrap();
        let early = repository.record_failure(live, "agent-a", "no_edit", &serde_json::json!({})).await;
        assert!(matches!(early, Err(Error::Conflict(_))), "{early:?}");
    }

    #[test]
    fn lifecycle_allows_feedback_loop_and_rejects_terminal_reopen() {
        assert!(AgentRunStatus::Created.can_transition_to(AgentRunStatus::Running));
        assert!(AgentRunStatus::Created.can_transition_to(AgentRunStatus::Failed));
        assert!(AgentRunStatus::Running.can_transition_to(AgentRunStatus::WaitingFeedback));
        assert!(AgentRunStatus::WaitingFeedback.can_transition_to(AgentRunStatus::Running));
        assert!(AgentRunStatus::Running.can_transition_to(AgentRunStatus::Completed));
        assert!(!AgentRunStatus::Completed.can_transition_to(AgentRunStatus::Running));
    }

    #[test]
    fn terminal_statuses_are_explicit() {
        assert!(AgentRunStatus::TimedOut.is_terminal());
        assert!(!AgentRunStatus::WaitingHuman.is_terminal());
        assert_eq!(
            AgentRunStatus::parse("waiting_feedback").unwrap().as_str(),
            "waiting_feedback"
        );
    }

    #[tokio::test]
    async fn postgres_run_lifecycle_round_trips_and_enforces_owner() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool);
        for (profile_id, profile_version) in [(Some("coding-worker".to_owned()), None), (None, Some(3))] {
            let invalid = repository
                .create(NewAgentRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    system_id: None,
                    spec_change_id: None,
                    agent_task_id: None,
                    repository_change_id: None,
                    parent_run_id: None,
                    subject: "agent-pilot".to_owned(),
                    token_kind: "agent".to_owned(),
                    harness: "codex".to_owned(),
                    provider: None,
                    model_id: None,
                    profile_id,
                    profile_version,
                    deployment_id: None,
                    deployment_catalog_entity_id: None,
                    deployment_version: None,
                    model_secret_store: None,
                    model_secret_name: None,
                    model_secret_version: None,
                })
                .await;
            assert!(invalid.is_err(), "a profile id and version must be an all-or-nothing pair");
        }
        let run_id = Uuid::new_v4();

        let created = repository
            .create(NewAgentRun {
                id: run_id,
                repo_id,
                system_id: None,
                spec_change_id: None,
                agent_task_id: None,
                repository_change_id: None,
                parent_run_id: None,
                subject: "agent-pilot".to_owned(),
                token_kind: "agent".to_owned(),
                harness: "codex".to_owned(),
                provider: Some("openai".to_owned()),
                model_id: Some("gpt-5".to_owned()),
                profile_id: Some("coding-worker".to_owned()),
                profile_version: Some(3),
                deployment_id: None,
                deployment_catalog_entity_id: None,
                deployment_version: None,
                model_secret_store: None,
                model_secret_name: None,
                model_secret_version: None,
            })
            .await
            .unwrap();
        assert_eq!(created.id, run_id);
        assert_eq!(created.status, AgentRunStatus::Created);
        assert_eq!(created.profile_id.as_deref(), Some("coding-worker"));
        assert_eq!(created.profile_version, Some(3));
        assert_eq!(
            repository.list_for_repo(repo_id, 10).await.unwrap().len(),
            1
        );

        let running = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::Running,
                Some("started"),
                None,
                &AgentRunUsageReport::default(),
            )
            .await
            .unwrap();
        assert!(running.started_at.is_some());

        let wrong_owner = repository
            .transition(
                run_id,
                "another-agent",
                AgentRunStatus::WaitingFeedback,
                None,
                None,
                &AgentRunUsageReport::default(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(wrong_owner, Error::Forbidden(_)),
            "got {wrong_owner:?}"
        );

        let waiting = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::WaitingFeedback,
                Some("need review"),
                None,
                &AgentRunUsageReport::default(),
            )
            .await
            .unwrap();
        assert_eq!(waiting.summary.as_deref(), Some("need review"));

        let resumed = repository
            .transition(run_id, "agent-pilot", AgentRunStatus::Running, None, None, &AgentRunUsageReport::default())
            .await
            .unwrap();
        assert_eq!(resumed.status, AgentRunStatus::Running);

        // `agent-run-usage-reporting` (REQ-AOBS-003): a real usage report
        // on the terminal transition persists, proving the COALESCE wiring
        // actually reaches these four columns, not just compiles.
        let completed = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::Completed,
                None,
                Some("verified"),
                &AgentRunUsageReport { input_tokens: Some(1234), output_tokens: Some(567), reported_cost_micros: Some(89), usage_source: Some("claude-code-cli".to_string()) },
            )
            .await
            .unwrap();
        assert!(completed.finished_at.is_some());
        assert_eq!(completed.outcome.as_deref(), Some("verified"));
        assert_eq!(completed.input_tokens, Some(1234));
        assert_eq!(completed.output_tokens, Some(567));
        assert_eq!(completed.reported_cost_micros, Some(89));
        assert_eq!(completed.usage_source.as_deref(), Some("claude-code-cli"));

        // A later transition that reports no usage must not erase what
        // the terminal one above already recorded -- design.md's own
        // Развилка 2.
        let reopen = repository
            .transition(run_id, "agent-pilot", AgentRunStatus::Running, None, None, &AgentRunUsageReport::default())
            .await
            .unwrap_err();
        assert!(matches!(reopen, Error::Conflict(_)), "got {reopen:?}");
        assert_eq!(
            repository.get(run_id).await.unwrap().status,
            AgentRunStatus::Completed
        );
    }

    /// `agent-run-usage-reporting` (REQ-AOBS-003), design.md Развилка 2:
    /// a run can transition several times before reaching a terminal
    /// status, and final usage numbers are typically only known at that
    /// terminal transition -- an intermediate transition that reports no
    /// usage must not wipe out what an earlier one already recorded.
    /// Uses a non-terminal round trip (`Running` -> `WaitingFeedback` ->
    /// `Running` again), unlike the lifecycle test above which can only
    /// prove usage persists once, on its own terminal transition.
    #[tokio::test]
    async fn a_later_transition_without_usage_does_not_erase_an_earlier_reported_value() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let run_id = Uuid::new_v4();
        let repository = PostgresAgentRunRepository::new(pool.clone());
        repository
            .create(NewAgentRun { id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None, subject: "agent-pilot".to_string(), token_kind: "agent".to_string(), harness: "claude".to_string(), provider: None, model_id: None, profile_id: None, profile_version: None, deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None })
            .await
            .unwrap();

        let running = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::Running,
                None,
                None,
                &AgentRunUsageReport { input_tokens: Some(100), output_tokens: Some(50), reported_cost_micros: None, usage_source: Some("claude-code-cli".to_string()) },
            )
            .await
            .unwrap();
        assert_eq!(running.input_tokens, Some(100));

        let waiting = repository.transition(run_id, "agent-pilot", AgentRunStatus::WaitingFeedback, None, None, &AgentRunUsageReport::default()).await.unwrap();
        assert_eq!(waiting.input_tokens, Some(100), "a transition reporting no usage must not erase the earlier reported value");
        assert_eq!(waiting.output_tokens, Some(50));
        assert_eq!(waiting.usage_source.as_deref(), Some("claude-code-cli"));

        let resumed = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::Running,
                None,
                None,
                &AgentRunUsageReport::default(),
            )
            .await
            .unwrap();
        assert_eq!(resumed.input_tokens, Some(100), "still not erased after a second usage-less transition");
    }

    #[tokio::test]
    async fn concurrent_diagnostic_admission_shares_capacity_and_unknown_blocks_until_reconciled() {
        use super::{NewDeploymentDiagnosticUsageReservation, PostgresAgentRunRepository};
        use std::sync::Arc;

        let pool = test_support::ephemeral_db_pool().await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(format!("dep-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let repository = Arc::new(PostgresAgentRunRepository::new(pool));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let reserve = |key: String, repository: Arc<PostgresAgentRunRepository>, barrier: Arc<tokio::sync::Barrier>| async move {
            barrier.wait().await;
            repository.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
                deployment_catalog_entity_id: deployment_id, operation_id: Uuid::new_v4(), request_key: key,
                origin: "model_verification".into(), reserved_tokens: 60,
            }, Some(100), Some(60)).await.unwrap()
        };
        let (first, second) = tokio::join!(reserve("diag-a".into(), repository.clone(), barrier.clone()), reserve("diag-b".into(), repository.clone(), barrier));
        assert_ne!(first, second, "two concurrent reserves of 60 cannot both fit a 100-token quota");
        let accepted_key = if first { "diag-a" } else { "diag-b" };
        repository.record_diagnostic_usage(deployment_id, accepted_key, Some(0), Some(0)).await.unwrap();
        let unknown_key = "diag-unknown";
        assert!(repository.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment_id, operation_id: Uuid::new_v4(), request_key: unknown_key.into(),
            origin: "model_verification".into(), reserved_tokens: 80,
        }, Some(100), Some(60)).await.unwrap());
        repository.record_diagnostic_usage(deployment_id, unknown_key, None, None).await.unwrap();
        assert!(!repository.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment_id, operation_id: Uuid::new_v4(), request_key: "diag-blocked".into(),
            origin: "model_verification".into(), reserved_tokens: 1,
        }, Some(100), Some(60)).await.unwrap());
        repository.record_diagnostic_usage(deployment_id, unknown_key, Some(0), Some(0)).await.unwrap();
        let late = repository.record_diagnostic_usage(deployment_id, unknown_key, Some(0), Some(0)).await.unwrap();
        assert_eq!(late.request_state, "known");
        assert!(matches!(repository.record_diagnostic_usage(deployment_id, unknown_key, Some(1), Some(0)).await, Err(common::Error::Conflict(_))), "a conflicting late report cannot rewrite the durable usage event");
    }
}
