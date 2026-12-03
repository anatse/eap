//! The history of a task (`agent-task-history`, REQ-ATH-001): what the platform and its agents did with it, in order.
//!
//! Events are written by database triggers (`0194-agent-task-event.sql`) at the places the platform changes a task, a run, a dispatch
//! evaluation or a retry, so no path has to remember to write one. This module reads them.

use chrono::{DateTime, Utc};
use common::{Error, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub struct TaskEvent {
    pub seq: i32,
    pub kind: String,
    pub run_id: Option<Uuid>,
    pub actor: Option<String>,
    pub data: Value,
    pub recorded_at: DateTime<Utc>,
}

/// Append a bounded managed-start fact under the same task lock as lifecycle history.
/// Bindings and times come from storage; this cannot change a task, claim, run or operation state.
pub async fn record_start_diagnostic(
    pool: &PgPool,
    repo_id: Uuid,
    task_id: Uuid,
    actor: &str,
    scoped_run: Option<Uuid>,
    request: &agent_controller_core::start_diagnostics::StartDiagnosticRequest,
) -> Result<()> {
    let mut tx = pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
    record_start_diagnostic_in(&mut tx, repo_id, task_id, actor, scoped_run, request).await?;
    tx.commit().await.map_err(|e| Error::Other(e.to_string()))
}

/// Compose a fact with the existing intent/retry transaction, so a committed provider wait has its evidence.
pub async fn record_start_diagnostic_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    repo_id: Uuid,
    task_id: Uuid,
    actor: &str,
    scoped_run: Option<Uuid>,
    request: &agent_controller_core::start_diagnostics::StartDiagnosticRequest,
) -> Result<()> {
    let invalid = || Error::InvalidInput("diagnostic identifiers do not match the managed operation".into());
    let requested_run = request.run_id.as_deref().map(Uuid::parse_str).transpose().map_err(|_| invalid())?;
    if scoped_run.is_some() && scoped_run != requested_run {
        return Err(Error::Forbidden("diagnostic is outside the caller's run".into()));
    }
    let task: Option<Uuid> = sqlx::query_scalar("SELECT id FROM agent_task WHERE id = $1 AND repo_id = $2 FOR UPDATE")
        .bind(task_id).bind(repo_id).fetch_optional(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
    if task.is_none() { return Err(Error::NotFound("task not found in repository".into())); }

    type StartBinding = (Uuid, Option<Uuid>, Option<Uuid>, Value, Option<DateTime<Utc>>);
    let current = sqlx::query_as::<_, StartBinding>(
        "SELECT i.id, j.id, COALESCE(j.child_run_id, i.run_id),
                jsonb_build_object('profile_id', COALESCE(j.profile_id, i.profile_id), 'profile_version', COALESCE(j.profile_version, i.profile_version),
                                   'deployment_id', i.selection_explanation->'selected'->'deployment_id',
                                   'deployment_version', i.selection_explanation->'selected'->'deployment_version',
                                   'max_model_rounds', i.selection_explanation->'selected'->'max_model_rounds',
                                   'max_tool_calls', i.selection_explanation->'selected'->'max_tool_calls',
                                   'budget_source', i.selection_explanation->'selected'->>'budget_source'),
                COALESCE(j.not_before, i.budget_retry_at)
           FROM managed_job_intent i LEFT JOIN managed_job_retry j ON j.intent_id = i.id AND j.operation_key = $3
          WHERE i.repo_id = $1 AND i.task_id = $2 AND (i.operation_key = $3 OR j.operation_key = $3)",
    ).bind(repo_id).bind(task_id).bind(&request.operation_key).fetch_optional(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
    // A late observation can describe a proven old operation, without borrowing the current attempt's identity.
    let historical = if current.is_none() && requested_run.is_some() {
        sqlx::query_as::<_, StartBinding>(
            "SELECT (data->>'intent_id')::uuid, (data->>'retry_id')::uuid, run_id, data->'catalog_snapshot', (data->>'retry_at')::timestamptz
               FROM agent_task_event WHERE task_id = $1 AND kind = 'diagnostic' AND run_id = $2
                    AND data->>'operation_key' = $3 AND data->>'intent_id' IS NOT NULL ORDER BY seq DESC LIMIT 1",
        ).bind(task_id).bind(requested_run).bind(&request.operation_key).fetch_optional(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?
    } else { None };
    let is_historical = historical.is_some();
    let binding = current.or(historical);
    if binding.is_none() && request.operation_key != format!("managed:{repo_id}:{task_id}") {
        return Err(invalid());
    }
    if binding.as_ref().and_then(|b| b.2).is_some_and(|id| requested_run.is_some_and(|run| run != id)) {
        return Err(invalid());
    }
    if let Some(run) = requested_run {
        let belongs_elsewhere: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM managed_job_intent WHERE repo_id = $1 AND run_id = $2 AND operation_key <> $3)
                 OR EXISTS (SELECT 1 FROM managed_job_retry WHERE repo_id = $1 AND child_run_id = $2 AND operation_key <> $3)",
        ).bind(repo_id).bind(run).bind(&request.operation_key).fetch_one(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if belongs_elsewhere && !is_historical { return Err(invalid()); }
    }
    let run = if let Some(id) = requested_run {
        sqlx::query_as::<_, (Uuid, Value)>(
            "SELECT r.id, jsonb_build_object('profile_id', r.profile_id, 'profile_version', r.profile_version,
                                           'deployment_id', r.deployment_id, 'deployment_version', r.deployment_version,
                                           'max_model_rounds', i.selected->'max_model_rounds',
                                           'max_tool_calls', i.selected->'max_tool_calls',
                                           'budget_source', i.selected->>'budget_source')
              FROM agent_run r
              LEFT JOIN LATERAL (SELECT selection_explanation->'selected' AS selected
                                   FROM managed_job_intent
                                  WHERE repo_id = $2 AND task_id = $3 AND run_id = r.id
                                  ORDER BY attempt DESC LIMIT 1) i ON true
             WHERE r.id = $1 AND r.repo_id = $2 AND r.agent_task_id = $3 AND r.harness = 'managed'",
        ).bind(id).bind(repo_id).bind(task_id).fetch_optional(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?
    } else { None };
    if let Some(id) = requested_run.filter(|_| run.is_none()) {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_run WHERE id = $1)")
            .bind(id).fetch_one(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if exists || binding.as_ref().is_none_or(|b| b.1.is_none() || b.2 != Some(id)) { return Err(invalid()); }
    }
    let run_id = run.as_ref().map(|r| r.0);
    let progress: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT max(recorded_at) FROM agent_run_event WHERE run_id = $1 AND event IN
            ('started', 'checkout_completed', 'plan_accepted', 'check_finished', 'committed', 'finished')",
    ).bind(run_id).fetch_one(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
    let code = if request.code == agent_controller_core::start_diagnostics::StartDiagnosticCode::WorkerStartFailed && progress.is_some() {
        agent_controller_core::start_diagnostics::StartDiagnosticCode::WorkerFailed
    } else { request.code };
    let (stage, retryable, next_action) = code.guidance();
    let parent_run: Option<Uuid> = if let Some(retry_id) = binding.as_ref().and_then(|b| b.1) {
        sqlx::query_scalar("SELECT parent_run_id FROM managed_job_retry WHERE id = $1").bind(retry_id)
            .fetch_optional(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?
    } else { None };
    let pins = run.as_ref().map(|r| r.1.clone()).or_else(|| binding.as_ref().map(|b| b.3.clone())).unwrap_or(Value::Null);
    let mut data = serde_json::json!({
        "code": code, "stage": stage, "retryable": retryable, "next_action": next_action,
        "operation_key": request.operation_key, "intent_id": binding.as_ref().map(|b| b.0),
        "retry_id": binding.as_ref().and_then(|b| b.1), "run_id": run_id,
        "parent_run_id": parent_run,
        "expected_run_id": requested_run, "catalog_snapshot": pins,
        "last_progress_at": progress.map(|time| time.to_rfc3339()),
        "retry_at": binding.as_ref().and_then(|b| b.4).map(|time| time.to_rfc3339()),
    });
    if data.to_string().len() > 4096 { return Err(Error::InvalidInput("diagnostic exceeds its bound".into())); }
    let previous: Option<Value> = sqlx::query_scalar(
        "SELECT data - 'observed_at' FROM agent_task_event WHERE task_id = $1 AND kind = 'diagnostic'
            AND data->>'operation_key' = $2 AND data->'expected_run_id' = $3 ORDER BY seq DESC LIMIT 1",
    ).bind(task_id).bind(&request.operation_key).bind(serde_json::json!(requested_run)).fetch_optional(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
    if previous.as_ref() != Some(&data) {
        let observed: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()").fetch_one(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
        data["observed_at"] = serde_json::json!(observed.to_rfc3339());
        sqlx::query("SELECT agent_task_event_add($1, 'diagnostic', $2, $3, $4)")
            .bind(task_id).bind(run_id).bind(actor).bind(data).execute(&mut **tx).await.map_err(|e| Error::Other(e.to_string()))?;
    }
    Ok(())
}

/// The events of a task after `after_seq`, oldest first, at most `limit` (1..=500).
pub async fn list(pool: &PgPool, task_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<TaskEvent>> {
    sqlx::query_as("SELECT seq, kind, run_id, actor, data, recorded_at FROM agent_task_event WHERE task_id = $1 AND seq > $2 ORDER BY seq LIMIT $3")
        .bind(task_id)
        .bind(after_seq.max(0))
        .bind(limit.clamp(1, 500))
        .fetch_all(pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))
}

/// An event with what its run says about the detailed journal -- the mark the task page needs to say "no journal was written" or to offer
/// the rounds. Never the journal itself: bodies are read through the run, with the rights to read the run.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub struct TaskHistoryEvent {
    pub seq: i32,
    pub kind: String,
    pub run_id: Option<Uuid>,
    pub actor: Option<String>,
    pub data: Value,
    pub recorded_at: DateTime<Utc>,
    pub journal_enabled: Option<bool>,
    pub journal_incomplete: Option<bool>,
    pub journal_entries: Option<i64>,
}

/// The history of a task after `after_seq`, oldest first, at most `limit` (1..=500); events of a run carry the state of its journal.
pub async fn history(pool: &PgPool, task_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<TaskHistoryEvent>> {
    sqlx::query_as(
        "SELECT e.seq, e.kind, e.run_id, e.actor, e.data, e.recorded_at,
                r.journal_enabled, (r.journal_first_missing_seq IS NOT NULL) AS journal_incomplete,
                (SELECT count(*) FROM agent_run_journal_entry j WHERE j.run_id = e.run_id) AS journal_entries
           FROM agent_task_event e LEFT JOIN agent_run r ON r.id = e.run_id
          WHERE e.task_id = $1 AND e.seq > $2 ORDER BY e.seq LIMIT $3",
    )
    .bind(task_id)
    .bind(after_seq.max(0))
    .bind(limit.clamp(1, 500))
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Other(e.to_string()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::agent_task::{AgentTaskPriority, AgentTaskRepository, PostgresAgentTaskRepository};
    use common::RepoId;
    use serde_json::json;

    /// One test executes migration 0210's rollback and re-applies it, which changes the schema every test in this binary shares. The
    /// rest must not run while that window is open, so the module's tests take turns.
    static SCHEMA_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Every kind a migration has ever added to the vocabulary of a task's history is still accepted at the head of the schema.
    /// Migration 0222 once recreated the constraint without `definition_changed` (added by 0216), so a database holding such
    /// rows could not migrate past it.
    #[tokio::test]
    async fn the_history_vocabulary_at_the_head_of_the_schema_holds_every_kind_a_migration_added() {
        let _turn = SCHEMA_SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let repo = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, '/tmp/unused')").bind(repo.as_uuid()).bind(format!("vocabulary-{repo}")).execute(&pool).await.unwrap();
        let task = PostgresAgentTaskRepository::new(pool.clone())
            .create(Uuid::new_v4(), repo, "vocabulary", "", AgentTaskPriority::Normal, "alice", None, None, &[])
            .await
            .unwrap();
        // Rolled back: the database is shared with the test that re-creates the constraint of 0210, which a committed row of a later kind would refuse.
        let mut tx = pool.begin().await.unwrap();
        for kind in ["diagnostic", "definition_changed", "recovery_requested", "recovery_confirmed"] {
            sqlx::query("SELECT agent_task_event_add($1, $2, NULL, NULL, '{}'::jsonb)")
                .bind(task.id)
                .bind(kind)
                .execute(&mut *tx)
                .await
                .unwrap_or_else(|e| panic!("the kind {kind} is refused at the head of the schema: {e}"));
        }
    }

    #[tokio::test]
    async fn start_diagnostics_preserve_operation_identity_progress_and_rollback_evidence() {
        let _turn = SCHEMA_SERIAL.lock().await;
        use agent_controller_core::start_diagnostics::{StartDiagnosticCode as Code, StartDiagnosticRequest};
        let pool = test_support::ephemeral_db_pool().await;
        let repo = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, '/tmp/unused')").bind(repo.as_uuid()).bind(format!("diag-{repo}")).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(Uuid::new_v4(), repo, "start", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let other = tasks.create(Uuid::new_v4(), repo, "other", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let run = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id, profile_id, profile_version) VALUES ($1, $2, 'controller', 'agent', 'managed', $3, 'coder', 7)")
            .bind(run).bind(repo.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        let intent: Uuid = sqlx::query_scalar("INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state) VALUES ($1, $2, 'diag-key', 'diag-key', 'coder', 7, $3, 'run_created') RETURNING id")
            .bind(repo.as_uuid()).bind(task.id).bind(run).fetch_one(&pool).await.unwrap();
        let fact = |code| StartDiagnosticRequest { operation_key: "diag-key".into(), code, run_id: Some(run.to_string()) };
        for code in [Code::ModelSecretFailed, Code::PullSecretFailed, Code::JobSubmitUnknown, Code::WorkerStartFailed, Code::CallbackFailed] {
            record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &fact(code)).await.unwrap();
        }
        let events = list(&pool, task.id, 0, 500).await.unwrap();
        let unknown = events.iter().find(|e| e.data["code"] == "job_submit_unknown").unwrap();
        assert_eq!(unknown.run_id, Some(run));
        assert_eq!(unknown.data["intent_id"], json!(intent));
        assert_eq!(unknown.data["catalog_snapshot"]["profile_version"], 7);
        assert_eq!(unknown.data["next_action"], "lookup_operation");
        assert_eq!(unknown.data["retryable"], false);
        assert!(unknown.data["last_progress_at"].is_null());
        let status: String = sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1").bind(run).fetch_one(&pool).await.unwrap();
        assert_eq!(status, "created", "observations do not fabricate lifecycle results");
        assert!(record_start_diagnostic(&pool, repo.as_uuid(), other.id, "controller", None, &fact(Code::CallbackFailed)).await.is_err());
        assert!(record_start_diagnostic(&pool, repo.as_uuid(), task.id, "other", Some(Uuid::new_v4()), &fact(Code::CallbackFailed)).await.is_err());
        let wrong_operation = StartDiagnosticRequest { operation_key: "foreign-operation".into(), ..fact(Code::CallbackFailed) };
        assert!(record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &wrong_operation).await.is_err());
        let forged_pre_run = StartDiagnosticRequest { operation_key: format!("managed:{repo}:{}", task.id), ..fact(Code::CallbackFailed) };
        assert!(record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &forged_pre_run).await.is_err());

        sqlx::query("INSERT INTO agent_run_event (run_id, seq, event) VALUES ($1, 1, 'checkout_completed')").bind(run).execute(&pool).await.unwrap();
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", Some(run), &fact(Code::CallbackFailed)).await.unwrap();
        let last = list(&pool, task.id, 0, 500).await.unwrap().pop().unwrap();
        assert!(last.data["last_progress_at"].as_str().is_some());

        // Execute the actual rollback directives, retaining both old history and new diagnostics.
        let migration = include_str!("../../../db/changelogs/0210-managed-start-diagnostics.sql");
        let rollback = migration.lines().filter_map(|line| line.strip_prefix("--rollback ")).collect::<Vec<_>>().join("\n");
        sqlx::raw_sql(sqlx::AssertSqlSafe(rollback)).execute(&pool).await.unwrap();
        assert_eq!(list(&pool, task.id, 0, 500).await.unwrap().len(), events.len() + 1);
        tasks.claim(task.id, "controller").await.unwrap();
        assert_eq!(list(&pool, task.id, 0, 500).await.unwrap().last().unwrap().kind, "claimed");
        sqlx::raw_sql(sqlx::AssertSqlSafe(test_support::extract_changeset(migration, "ai-author:0210-managed-start-diagnostics"))).execute(&pool).await.unwrap();
        // Re-applying 0210 alone would leave the head schema's kind constraint at the 0210 vocabulary; restore the head's own list so
        // tests that run after this one in the same binary still see every kind 0216 and 0222 added.
        sqlx::raw_sql(sqlx::AssertSqlSafe(
            "ALTER TABLE agent_task_event DROP CONSTRAINT agent_task_event_kind_check; \
             ALTER TABLE agent_task_event ADD CONSTRAINT agent_task_event_kind_check CHECK (kind IN ( \
                 'created', 'claimed', 'released', 'blocked', 'reopened', 'completed', 'cancelled', \
                 'dispatched', 'waiting', 'run_started', 'run_finished', 'retry_scheduled', 'escalated', 'mr_linked', 'diagnostic', \
                 'definition_changed', 'recovery_requested', 'recovery_confirmed' \
             ));",
        )).execute(&pool).await.unwrap();
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &fact(Code::WorkerStartPending)).await.unwrap();
        assert_eq!(list(&pool, task.id, 0, 500).await.unwrap().last().unwrap().data["code"], "worker_start_pending");
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &fact(Code::WorkerStartFailed)).await.unwrap();
        assert_eq!(list(&pool, task.id, 0, 500).await.unwrap().last().unwrap().data["code"], "worker_failed", "a proven worker progress distinguishes work failure from startup failure");

        let successor = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id) VALUES ($1, $2, 'controller', 'agent', 'managed', $3)")
            .bind(successor).bind(repo.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE managed_job_intent SET operation_key = 'next-attempt', run_id = $2 WHERE id = $1")
            .bind(intent).bind(successor).execute(&pool).await.unwrap();
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", Some(run), &fact(Code::CallbackFailed)).await.unwrap();
        let late = list(&pool, task.id, 0, 500).await.unwrap().pop().unwrap();
        assert_eq!(late.run_id, Some(run));
        assert_eq!(late.data["operation_key"], "diag-key");
        let active: Uuid = sqlx::query_scalar("SELECT run_id FROM managed_job_intent WHERE id = $1").bind(intent).fetch_one(&pool).await.unwrap();
        assert_eq!(active, successor, "late facts never replace the current attempt");
    }

    /// managed-agent-operability 2.4 (REQ-MAR-001): a sweep that re-confirms the same live operation with the
    /// same stage code and no new progress writes one event, not one per tick; a new stage code, a new attempt
    /// or an updated last progress writes a new one, and the first fact of every attempt is always recorded.
    /// Seen live: Run 3949c86e wrote `job_confirmed` on every sweep tick (seq 74/76/77 within ~20 seconds).
    /// The trap the last assertion closes: a dedup that compares only code+stage would swallow the
    /// `job_confirmed` -> `worker_start_pending` -> `worker_failed` transition.
    #[tokio::test]
    async fn repeated_confirmations_without_new_progress_are_one_event_not_one_per_tick() {
        let _turn = SCHEMA_SERIAL.lock().await;
        use agent_controller_core::start_diagnostics::{StartDiagnosticCode as Code, StartDiagnosticRequest};
        let pool = test_support::ephemeral_db_pool().await;
        let repo = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, '/tmp/unused')")
            .bind(repo.as_uuid()).bind(format!("dedup-{repo}")).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(Uuid::new_v4(), repo, "dedup", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let run = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id, profile_id, profile_version) VALUES ($1, $2, 'controller', 'agent', 'managed', $3, 'coder', 7)")
            .bind(run).bind(repo.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        let confirm = |operation_key: &str, code| StartDiagnosticRequest {
            operation_key: operation_key.into(), code, run_id: Some(run.to_string()),
        };
        sqlx::query("INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state) VALUES ($1, $2, 'dedup-key', 'dedup-key', 'coder', 7, $3, 'job_created')")
            .bind(repo.as_uuid()).bind(task.id).bind(run).execute(&pool).await.unwrap();
        let diagnostics = || {
            let pool = pool.clone();
            let id = task.id;
            async move {
                list(&pool, id, 0, 500).await.unwrap()
                    .into_iter().filter(|event| event.kind == "diagnostic").collect::<Vec<_>>()
            }
        };

        // Ten sweeps confirm the same live Job with no progress: the first fact of the attempt, once.
        for _ in 0..10 {
            record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &confirm("dedup-key", Code::JobConfirmed)).await.unwrap();
        }
        let so_far = diagnostics().await;
        assert_eq!(so_far.len(), 1, "ten identical confirmations without progress are one event: {so_far:#?}");

        // An updated last progress is a new fact, and repeats at that progress are still one.
        sqlx::query("INSERT INTO agent_run_event (run_id, seq, event) VALUES ($1, 1, 'started')").bind(run).execute(&pool).await.unwrap();
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &confirm("dedup-key", Code::JobConfirmed)).await.unwrap();
        let progressed = diagnostics().await;
        assert_eq!(progressed.len(), 2, "an updated last progress writes a new event");
        assert!(progressed[1].data["last_progress_at"].as_str().is_some());
        for _ in 0..10 {
            record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &confirm("dedup-key", Code::JobConfirmed)).await.unwrap();
        }
        assert_eq!(diagnostics().await.len(), 2, "repeats at the same progress add nothing");

        // A stage-code change is always a new fact: the worker_start transition is never swallowed.
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &confirm("dedup-key", Code::WorkerStartPending)).await.unwrap();
        record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &confirm("dedup-key", Code::WorkerStartFailed)).await.unwrap();
        let transition = diagnostics().await;
        assert_eq!(transition.len(), 4, "job_confirmed -> worker_start_pending -> worker_failed are three separate events");
        assert_eq!(transition[2].data["code"], "worker_start_pending");
        assert_eq!(transition[3].data["code"], "worker_failed", "a proven worker progress distinguishes work failure from startup failure");

        // A new attempt spends a new operation key: its first fact is always recorded, and it dedups from there.
        sqlx::query("UPDATE managed_job_intent SET operation_key = 'dedup-key:attempt-2' WHERE repo_id = $1 AND task_id = $2")
            .bind(repo.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        for _ in 0..10 {
            record_start_diagnostic(&pool, repo.as_uuid(), task.id, "controller", None, &confirm("dedup-key:attempt-2", Code::JobConfirmed)).await.unwrap();
        }
        let new_attempt = diagnostics().await;
        assert_eq!(new_attempt.len(), 5, "the first fact of a new attempt is always recorded, once");
        assert_eq!(new_attempt[4].data["operation_key"], "dedup-key:attempt-2");

        // The pre-run boundary (no run yet, no intent) dedups the same way: a capacity wait ticked every
        // sweep must not flood the history it is supposed to explain.
        let fresh = tasks.create(Uuid::new_v4(), repo, "fresh", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let waiting = StartDiagnosticRequest { operation_key: format!("managed:{repo}:{}", fresh.id), code: Code::LeaseUnavailable, run_id: None };
        for _ in 0..10 {
            record_start_diagnostic(&pool, repo.as_uuid(), fresh.id, "controller", None, &waiting).await.unwrap();
        }
        let waiting_events = list(&pool, fresh.id, 0, 500).await.unwrap()
            .into_iter().filter(|event| event.kind == "diagnostic").collect::<Vec<_>>();
        assert_eq!(waiting_events.len(), 1, "a pre-run capacity wait without progress is one event: {waiting_events:#?}");
    }

    /// agent-task-history 2.6 (REQ-ATH-001): a task that is created, waits for an image of its stack, is dispatched, claimed, run, failed,
    /// retried and escalated, released, cancelled, reopened and completed has its history, in the order it happened, written by the platform
    /// whichever path changed it; a hundred polls of the same wait are one event; and the history does not depend on the journal setting.
    #[tokio::test]
    async fn a_task_has_its_history_whichever_path_changed_it() {
        let _turn = SCHEMA_SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id.as_uuid()).bind(format!("task-history-{repo_id}")).bind("/tmp/unused").execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(Uuid::new_v4(), repo_id, "kotlin task", "", AgentTaskPriority::Normal, "alice", None, None, &["kotlin".to_owned()]).await.unwrap();
        let events = |after: i32| {
            let pool = pool.clone();
            let id = task.id;
            async move { list(&pool, id, after, 500).await.unwrap() }
        };
        let kinds = |events: &[TaskEvent]| events.iter().map(|e| e.kind.clone()).collect::<Vec<_>>();
        let evaluate = |state: &'static str, explanation: Value| {
            let pool = pool.clone();
            let (repo, id) = (repo_id.as_uuid(), task.id);
            async move {
                sqlx::query("INSERT INTO managed_dispatch_evaluation (repo_id, task_id, dedup_key, state, explanation) VALUES ($1, $2, 'managed:repo:task', $3, $4)
                             ON CONFLICT (repo_id, task_id, dedup_key) DO UPDATE SET state = EXCLUDED.state, explanation = EXCLUDED.explanation, updated_at = now()")
                    .bind(repo).bind(id).bind(state).bind(explanation).execute(&pool).await.unwrap();
            }
        };

        // No profile has the stack: a hundred polls say the same thing, and the history says it once.
        let waiting = json!({"role": "coding", "reason": "no_profile_for_stack: kotlin", "excluded_candidates": ["java-worker@1:missing_capability:stack:kotlin"]});
        for _ in 0..100 {
            evaluate("waiting", waiting.clone()).await;
        }
        let so_far = events(0).await;
        assert_eq!(kinds(&so_far), ["created", "waiting"], "{so_far:#?}");
        assert_eq!(so_far[1].data["reason"], "no_profile_for_stack: kotlin");
        assert_eq!(so_far[0].actor.as_deref(), Some("alice"));

        // The same wait with other candidates is a different fact; a selection is a dispatch, and polled again it is one.
        evaluate("waiting", json!({"role": "coding", "reason": "no_profile_for_stack: kotlin", "excluded_candidates": []})).await;
        let selected = json!({"role": "coding", "selected": {"profile_id": "kotlin-worker", "profile_version": 1, "deployment_id": "d", "deployment_version": 1, "model_id": "m"}});
        for _ in 0..3 {
            evaluate("selected", selected.clone()).await;
        }
        let claimed = tasks.claim(task.id, "agent-1").await.unwrap();
        assert_eq!(claimed.status.as_str(), "in_progress");

        // A run: it starts, fails with a class, and the chain retries it on a stronger profile.
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id, profile_id, profile_version) VALUES ($1, $2, 'agent-1', 'agent', 'managed', $3, 'kotlin-worker', 1)")
            .bind(run_id).bind(repo_id.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET status = 'running', started_at = now() WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'test_failed', '{}')").bind(run_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET status = 'failed', outcome = 'failed', finished_at = now() WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        // Setting a terminal status again changes nothing in the history.
        sqlx::query("UPDATE agent_run SET status = 'failed', summary = 'again' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        let intent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state)
             VALUES ($1, $2, $3, $4, 'kotlin-worker', 1, $5, 'job_created') RETURNING id")
            .bind(repo_id.as_uuid()).bind(task.id).bind(format!("k-{}", task.id)).bind(format!("o-{}", task.id)).bind(run_id)
            .fetch_one(&pool).await.unwrap_or_else(|e| panic!("intent: {e}"));
        let child = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id) VALUES ($1, $2, 'agent-1', 'agent', 'managed', $3)").bind(child).bind(repo_id.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO managed_job_retry (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version, escalation_level, root_profile_id, root_profile_version, profile_attempt)
                     VALUES ($1, $2, $3, 2, $4, $5, $6, 'strong-worker', 1, 1, 'kotlin-worker', 1, 1)")
            .bind(intent_id).bind(repo_id.as_uuid()).bind(task.id).bind(run_id).bind(child).bind(format!("retry-{}", task.id)).execute(&pool).await.unwrap();

        // The task goes back, is cancelled, returns, is claimed again and completed -- by the repository, as every caller does.
        tasks.release(task.id, "agent-1").await.unwrap();
        tasks.cancel(task.id).await.unwrap();
        tasks.reopen_cancelled(task.id).await.unwrap();
        tasks.claim(task.id, "agent-2").await.unwrap();
        tasks.complete(task.id, "agent-2").await.unwrap();

        let all = events(0).await;
        assert_eq!(
            kinds(&all),
            ["created", "waiting", "waiting", "dispatched", "claimed", "run_started", "run_finished", "retry_scheduled", "escalated", "released", "cancelled", "run_finished", "reopened", "claimed", "completed"],
            "{all:#?}"
        );
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), (1..=15).collect::<Vec<_>>(), "numbered without gaps, in the order things happened");
        let by_kind = |kind: &str| all.iter().filter(|e| e.kind == kind).collect::<Vec<_>>();
        assert_eq!(by_kind("dispatched")[0].data["profile_id"], "kotlin-worker");
        assert_eq!(by_kind("claimed")[0].actor.as_deref(), Some("agent-1"));
        assert_eq!(by_kind("claimed")[1].actor.as_deref(), Some("agent-2"));
        let finished = by_kind("run_finished")[0];
        assert_eq!((finished.run_id, finished.data["status"].as_str(), finished.data["failure_class"].as_str()), (Some(run_id), Some("failed"), Some("test_failed")));
        assert_eq!(by_kind("retry_scheduled")[0].data["failure_class"], "test_failed");
        let escalated = by_kind("escalated")[0];
        assert_eq!((escalated.data["from_profile_id"].as_str(), escalated.data["profile_id"].as_str()), (Some("kotlin-worker"), Some("strong-worker")));
        assert_eq!(by_kind("reopened")[0].data["from"], "cancelled");
        // Cancelling the task cancelled the run reserved for the retry, and that is in the history too, as the run it was.
        let cancelled_run = by_kind("run_finished")[1];
        assert_eq!((cancelled_run.run_id, cancelled_run.data["status"].as_str()), (Some(child), Some("cancelled")));

        // Paging by seq.
        assert_eq!(events(13).await.iter().map(|e| e.seq).collect::<Vec<_>>(), [14, 15]);
        // The history is not the detailed journal: nothing in it depends on the organization's setting.
        let columns: Vec<String> = sqlx::query_scalar("SELECT column_name FROM information_schema.columns WHERE table_name = 'agent_task_event'").fetch_all(&pool).await.unwrap();
        assert!(!columns.iter().any(|c| c.contains("journal")), "{columns:?}");
    }
}
