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

use crate::evidence;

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
    pub execution_plan_id: Option<Uuid>,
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
    /// Gateway accounting mode copied from the deployment's current version when this run is created.
    pub gateway_mode: String,
    /// The arm of the context comparison (`compiled` or `legacy`), copied from the deployment's current version when this run
    /// is created (context-ab-eval REQ-CAB-001); a deployment without the setting means `compiled`.
    pub context_mode: String,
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
    pub deleted_at: Option<DateTime<Utc>>,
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
}

pub struct PostgresAgentRunRepository {
    pool: PgPool,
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
    execution_plan_id: Option<Uuid>,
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
    gateway_mode: String,
    context_mode: String,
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

const RUN_COLUMNS: &str = "id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, execution_plan_id, subject, token_kind, harness, provider, model_id, profile_id, profile_version, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, gateway_mode, context_mode, status, context_pack_id, grant_id, started_at, finished_at, input_tokens, output_tokens, reported_cost_micros, usage_source, outcome, summary, journal_enabled, journal_first_missing_seq, created_at, updated_at";

fn row_to_run(row: Row) -> Result<AgentRun> {
    Ok(AgentRun {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        system_id: row.system_id,
        spec_change_id: row.spec_change_id,
        agent_task_id: row.agent_task_id,
        repository_change_id: row.repository_change_id,
        parent_run_id: row.parent_run_id,
        execution_plan_id: row.execution_plan_id,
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
        gateway_mode: row.gateway_mode,
        context_mode: row.context_mode,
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

impl PostgresAgentRunRepository {
    /// Creates and links the run before its credential can be issued.
    pub async fn create_for_pslc_attempt(&self, attempt_id: Uuid, run: NewAgentRun) -> Result<AgentRun> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        let (existing, eligible): (Option<Uuid>, bool) = sqlx::query_as(
            "SELECT attempt.agent_run_id,
                    instance.state = 'running' AND instance.context_expires_at > now()
                    AND EXISTS (SELECT 1 FROM pslc_environment_access access
                                 WHERE access.environment = instance.environment
                                   AND access.allowed AND access.valid_until > now())
               FROM pslc_workflow_attempt attempt
               JOIN pslc_workflow_instance instance ON instance.id = attempt.instance_id
              WHERE attempt.id = $1 AND attempt.execution_project_id = $2
              FOR UPDATE OF attempt",
        )
        .bind(attempt_id)
        .bind(run.repo_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(error.to_string()))?
        .ok_or_else(|| Error::NotFound(format!("PSLC attempt {attempt_id}")))?;
        if !eligible || run.harness != "managed" || run.parent_run_id.is_some() {
            return Err(Error::Forbidden("PSLC requires an eligible attempt and a managed root run".into()));
        }
        if existing.is_some() {
            return Err(Error::Conflict("PSLC attempt already has a run".into()));
        }
        let created = Self::insert_run(&mut *tx, run).await?;
        if created.gateway_mode != "enforce" {
            return Err(Error::Forbidden("PSLC requires Model Gateway enforcement".into()));
        }
        sqlx::query("UPDATE pslc_workflow_attempt SET agent_run_id = $2 WHERE id = $1")
            .bind(attempt_id)
            .bind(created.id)
            .execute(&mut *tx)
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(created)
    }

    async fn insert_run<'e>(executor: impl sqlx::PgExecutor<'e>, run: NewAgentRun) -> Result<AgentRun> {
        let query = format!(
            "WITH binding AS ( \
                 SELECT COALESCE($3, parent.system_id, change.system_id) AS system_id, \
                        COALESCE($4, parent.spec_change_id, direct_change.spec_change_id, task_change.spec_change_id) AS spec_change_id, \
                        COALESCE($6, parent.repository_change_id, task.repository_change_id) AS repository_change_id, \
                        parent.execution_plan_id AS parent_plan_id \
                   FROM (SELECT 1) seed \
                   LEFT JOIN agent_run parent ON parent.id = $7 \
                   LEFT JOIN repository_change direct_change ON direct_change.id = $6 \
                   LEFT JOIN agent_task task ON task.id = $5 \
                   LEFT JOIN repository_change task_change ON task_change.id = task.repository_change_id \
                   LEFT JOIN spec_change change ON change.id = COALESCE($4, parent.spec_change_id, direct_change.spec_change_id, task_change.spec_change_id) \
             ) \
             INSERT INTO agent_run (id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, provider, model_id, profile_id, profile_version, deployment_id, deployment_catalog_entity_id, deployment_version, model_secret_store, model_secret_name, model_secret_version, execution_plan_id, gateway_mode, context_mode, journal_enabled) \
             SELECT $1, $2, binding.system_id, binding.spec_change_id, $5, binding.repository_change_id, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, \
                    CASE WHEN $7::uuid IS NOT NULL THEN binding.parent_plan_id ELSE (SELECT plan.id FROM spec_execution_plan plan WHERE plan.spec_change_id = binding.spec_change_id ORDER BY plan.version DESC LIMIT 1) END, \
                    COALESCE((SELECT version.body->>'gateway_mode' FROM catalog_entity entity JOIN catalog_entity_version version ON version.entity_id = entity.id AND version.version = entity.current_version WHERE entity.id = $16 AND entity.kind = 'deployment'), 'shadow'), \
                    COALESCE((SELECT version.body->>'context_mode' FROM catalog_entity entity JOIN catalog_entity_version version ON version.entity_id = entity.id AND version.version = entity.current_version WHERE entity.id = $16 AND entity.kind = 'deployment'), 'compiled'), \
                    COALESCE((SELECT o.agent_run_journal_enabled FROM repository r JOIN organization o ON o.id = r.org_id WHERE r.id = $2), false) \
               FROM binding RETURNING {RUN_COLUMNS}"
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
            .fetch_one(executor)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(database) if database.is_unique_violation() && database.constraint() == Some("agent_run_one_managed_child_per_parent") =>
                    Error::Conflict("the parent Agent Run already has its managed continuation: a parent gets at most one managed child run".into()),
                _ => Error::Other(format!("failed to create agent run: {e}")),
            })?;
        row_to_run(row)
    }
}

#[async_trait]
impl AgentRunRepository for PostgresAgentRunRepository {
    async fn create(&self, run: NewAgentRun) -> Result<AgentRun> {
        Self::insert_run(&self.pool, run).await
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
            "SELECT seq, kind, round, recorded_at, size_bytes, original_size_bytes, truncated, content_sha256, blob_key, deleted_at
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
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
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
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let run = row_to_run(
            row.ok_or_else(|| Error::Conflict(format!("agent run {id} changed concurrently")))?,
        )?;
        // evidence-graph REQ-EVG-003: a run that reaches a terminal status leaves what it reported, in the transaction of the change. The
        // status guard of the update lets one caller win a concurrent pair, and a terminal status has no way out, so it is written once.
        if run.status.is_terminal() {
            evidence::record_agent_reported(
                &mut *tx,
                &evidence::AgentReport {
                    repo_id: run.repo_id,
                    run_id: run.id,
                    subject: &run.subject,
                    status: run.status.as_str(),
                    outcome: run.outcome.as_deref(),
                    repository_change_id: run.repository_change_id,
                    agent_task_id: run.agent_task_id,
                },
            )
            .await?;
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(run)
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
    use super::{AgentRunRepository, AgentRunStatus, AgentRunUsageReport, NewAgentRun, PostgresAgentRunRepository};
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
    async fn a_run_pins_the_deployment_gateway_mode_at_creation() {
        use serde_json::json;
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        let deployment_slug = format!("dep-{}", deployment_id.simple());
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(&deployment_slug).execute(&pool).await.unwrap();
        let legacy_body = json!({"provider":"ollama","model_id":"qwen","enabled":true});
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'test')")
            .bind(deployment_id).bind(&legacy_body).execute(&pool).await.unwrap();
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let create_run = |id| NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "agent-a".into(), token_kind: "agent".into(), harness: "codex".into(), provider: None, model_id: None,
            profile_id: Some("worker".into()), profile_version: Some(1), deployment_id: Some(deployment_slug.clone()),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1), model_secret_store: Some("platform".into()),
            model_secret_name: Some("key".into()), model_secret_version: Some(1),
        };
        let old = Uuid::new_v4();
        assert_eq!(repository.create(create_run(old)).await.unwrap().gateway_mode, "shadow", "a deployment version without the field means shadow");
        sqlx::query("INSERT INTO deployment_token_usage_event (deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, is_unknown, request_state, reserved_tokens, estimated_input_tokens, request_outcome) VALUES ($1, $2, $3, 'old-ledger-row', 'coding', 4, 5, false, 'known', 0, 4, 'success')")
            .bind(deployment_id).bind(repo_id.as_uuid()).bind(old).execute(&pool).await.unwrap();
        let enforce_body = json!({"provider":"ollama","model_id":"qwen","enabled":true,"gateway_mode":"enforce"});
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 2, $2, 'test')")
            .bind(deployment_id).bind(enforce_body).execute(&pool).await.unwrap();
        sqlx::query("UPDATE catalog_entity SET current_version = 2 WHERE id = $1").bind(deployment_id).execute(&pool).await.unwrap();
        let enforce = Uuid::new_v4();
        assert_eq!(repository.create(create_run(enforce)).await.unwrap().gateway_mode, "enforce");
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 3, $2, 'test')")
            .bind(deployment_id).bind(legacy_body).execute(&pool).await.unwrap();
        sqlx::query("UPDATE catalog_entity SET current_version = 3 WHERE id = $1").bind(deployment_id).execute(&pool).await.unwrap();
        let shadow = Uuid::new_v4();
        assert_eq!(repository.create(create_run(shadow)).await.unwrap().gateway_mode, "shadow");
        assert_eq!(repository.get(enforce).await.unwrap().gateway_mode, "enforce", "changing the deployment does not rewrite existing runs");
        let ledger: Vec<(Uuid, String, i64, i64)> = sqlx::query_as("SELECT agent_run_id, request_key, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY request_key")
            .bind(deployment_id).fetch_all(&pool).await.unwrap();
        assert_eq!(ledger, vec![(old, "old-ledger-row".into(), 4, 5)], "mode changes never rewrite prior ledger entries");
    }

    /// context-ab-eval REQ-CAB-001: a run takes the arm of the context comparison from the current version of its deployment when it
    /// is created (`compiled` when the version has none), and a later change of the deployment does not rewrite a run that exists.
    #[tokio::test]
    async fn a_run_pins_the_deployment_context_mode_at_creation() {
        use serde_json::json;
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        let org_slug = format!("org_{}", org_id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
            .bind(org_id).bind(&org_slug).bind(&org_slug).execute(&pool).await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id).execute(&pool).await.unwrap();
        let deployment_id = Uuid::new_v4();
        let deployment_slug = format!("dep-{}", deployment_id.simple());
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id).bind(&deployment_slug).execute(&pool).await.unwrap();
        let without = json!({"provider":"ollama","model_id":"qwen","enabled":true});
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'test')")
            .bind(deployment_id).bind(&without).execute(&pool).await.unwrap();
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let create_run = |id| NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "agent-a".into(), token_kind: "agent".into(), harness: "codex".into(), provider: None, model_id: None,
            profile_id: Some("worker".into()), profile_version: Some(1), deployment_id: Some(deployment_slug.clone()),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1), model_secret_store: Some("platform".into()),
            model_secret_name: Some("key".into()), model_secret_version: Some(1),
        };
        let compiled = Uuid::new_v4();
        assert_eq!(repository.create(create_run(compiled)).await.unwrap().context_mode, "compiled", "a deployment version without the field means compiled");
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 2, $2, 'test')")
            .bind(deployment_id).bind(json!({"provider":"ollama","model_id":"qwen","enabled":true,"context_mode":"legacy"})).execute(&pool).await.unwrap();
        sqlx::query("UPDATE catalog_entity SET current_version = 2 WHERE id = $1").bind(deployment_id).execute(&pool).await.unwrap();
        let legacy = Uuid::new_v4();
        assert_eq!(repository.create(create_run(legacy)).await.unwrap().context_mode, "legacy");
        assert_eq!(repository.get(compiled).await.unwrap().context_mode, "compiled", "changing the deployment does not rewrite existing runs");
        let run_without_deployment = Uuid::new_v4();
        let mut bare = create_run(run_without_deployment);
        bare.deployment_id = None; bare.deployment_catalog_entity_id = None; bare.deployment_version = None;
        bare.model_secret_store = None; bare.model_secret_name = None; bare.model_secret_version = None;
        assert_eq!(repository.create(bare).await.unwrap().context_mode, "compiled", "a run without a deployment is compiled");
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

    async fn created_run(repository: &PostgresAgentRunRepository, repo_id: RepoId, subject: &str) -> Uuid {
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
        id
    }

    /// What the evidence index holds as the report of a run: the kind of its subject, the body and the principal that reported.
    async fn reports_of(pool: &PgPool, run_id: Uuid) -> Vec<(String, serde_json::Value, String)> {
        sqlx::query_as("SELECT subject_kind, predicate, produced_by_id FROM evidence WHERE subject_ref = $1 AND predicate_type = 'agent.reported' ORDER BY produced_at, id")
            .bind(run_id.to_string())
            .fetch_all(pool)
            .await
            .unwrap()
    }

    /// evidence-graph REQ-EVG-003: each way a run ends, not only the completed one, leaves one report with its outcome; the states before
    /// the end leave none, and a second terminal call is refused and leaves none.
    #[tokio::test]
    async fn every_terminal_status_leaves_one_report_and_a_repeat_leaves_none() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool.clone());
        let usage = AgentRunUsageReport::default();
        let waiting = [AgentRunStatus::Running, AgentRunStatus::WaitingHuman];
        let cases: [(&[AgentRunStatus], AgentRunStatus, Option<&str>); 4] = [
            (&waiting, AgentRunStatus::Completed, Some("completed")),
            (&[], AgentRunStatus::Failed, Some("failed")),
            (&[], AgentRunStatus::Cancelled, None),
            (&[AgentRunStatus::Running], AgentRunStatus::TimedOut, Some("timed_out")),
        ];
        for (index, (before, terminal, outcome)) in cases.into_iter().enumerate() {
            let subject = format!("reporter-{index}");
            let run_id = created_run(&repository, repo_id, &subject).await;
            for status in before {
                repository.transition(run_id, &subject, *status, None, None, &usage).await.unwrap();
            }
            assert!(reports_of(&pool, run_id).await.is_empty(), "{terminal:?}: a run that has not ended has reported nothing");

            repository.transition(run_id, &subject, terminal, None, outcome, &usage).await.unwrap();
            assert_eq!(
                reports_of(&pool, run_id).await,
                vec![("agent_run".to_string(), serde_json::json!({ "outcome": outcome, "status": terminal.as_str() }), subject.clone())],
                "{terminal:?}: one report, with the outcome and the status"
            );
            assert!(matches!(repository.transition(run_id, &subject, terminal, None, outcome, &usage).await, Err(Error::Conflict(_))), "{terminal:?}: a terminal run does not end twice");
            assert_eq!(reports_of(&pool, run_id).await.len(), 1, "{terminal:?}: the refused call wrote nothing");
        }
    }

    /// The report is written on the connection of the transition's transaction: on a pool of one connection a write made outside it
    /// cannot get a connection and fails.
    #[tokio::test]
    async fn the_report_is_written_in_the_transaction_of_the_transition() {
        let shared = test_support::ephemeral_db_pool().await;
        let single = sqlx::postgres::PgPoolOptions::new().max_connections(1).acquire_timeout(std::time::Duration::from_secs(3)).connect_with((*shared.connect_options()).clone()).await.unwrap();
        let repo_id = make_repo(&shared).await;
        let repository = PostgresAgentRunRepository::new(single);
        let run_id = created_run(&repository, repo_id, "tx-reporter").await;
        repository.transition(run_id, "tx-reporter", AgentRunStatus::Failed, None, Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
        assert_eq!(reports_of(&shared, run_id).await.len(), 1);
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

}
