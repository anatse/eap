//! Reading the history of a task (`agent-images-and-run-journal` D14, REQ-ATH-002). One page-building function for the REST route and the MCP
//! tool. A page carries the events of every run of the task and, per run event, only the *state* of the run's detailed journal; the journal
//! bodies stay behind the run's own reading route and tool, so the right to read a task never reads a prompt.

use metadata::AgentTaskRepository;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const DEFAULT_PAGE_EVENTS: i64 = 100;
pub const MAX_PAGE_EVENTS: i64 = 500;

/// What a run says about its detailed journal, so the page can offer the rounds or say none was written.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct RunJournalMark {
    /// A journal was to be written for the run (the setting when it was created).
    pub enabled: bool,
    pub incomplete: bool,
    pub entries: i64,
    /// `written` when the run has entries to open; `not_written` when the setting was off, the run wrote none, or the journals were deleted.
    pub state: &'static str,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TaskHistoryEventOutput {
    pub seq: i32,
    pub kind: String,
    pub run_id: Option<Uuid>,
    pub actor: Option<String>,
    pub data: Value,
    pub recorded_at: chrono::DateTime<chrono::Utc>,
    /// Sanitized managed-start fact. Raw operation IDs and catalog snapshots stay in storage.
    pub diagnostic: Option<ManagedStartDiagnostic>,
    /// Present on the events of a run.
    pub journal: Option<RunJournalMark>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TaskHistoryPage {
    pub task_id: Uuid,
    pub events: Vec<TaskHistoryEventOutput>,
    /// `not_loaded` means another history page can still contain diagnostics.
    pub diagnostics: DiagnosticProjection,
    /// Sanitized reason the dispatcher is still waiting, including only aggregate exclusion categories.
    pub dispatch_evaluation: Option<DispatchEvaluationProjection>,
    /// Pass this as `after_seq` for the next page; absent on the last page.
    pub next_after_seq: Option<i32>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct DispatchEvaluationProjection {
    pub state: String,
    pub reason: &'static str,
    pub excluded_candidates: Vec<ExcludedCandidateCount>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ExcludedCandidateCount {
    pub reason: &'static str,
    pub count: usize,
}

fn safe_exclusion_reason(value: &str) -> &'static str {
    let reason = value.split_once(':').map(|(_, reason)| reason).unwrap_or(value);
    let reason = reason.split(':').next().unwrap_or(reason);
    match reason {
        "missing_profile" | "missing_deployment" => "missing_catalog_entry",
        "role_mismatch" => "role_mismatch",
        "not_assigned" => "not_assigned",
        "missing_capability" => "missing_capability",
        "insufficient_isolation" => "insufficient_isolation",
        "concurrency_disabled" | "at_capacity" => "capacity",
        "invalid_credential_ref" => "credential_configuration",
        "not_ready" | "configuration" | "no_image" | "invalid_image" => "configuration",
        _ => "other",
    }
}

fn safe_dispatch_reason(explanation: &Value, selected: bool) -> &'static str {
    if selected {
        "selected"
    } else if explanation.get("reason").and_then(Value::as_str).is_some_and(|reason| reason.starts_with("no_profile_for_stack:")) {
        "no_profile_for_stack"
    } else {
        "no_eligible_profile"
    }
}

fn summarize_exclusions(explanation: &Value) -> Vec<ExcludedCandidateCount> {
    let mut counts = BTreeMap::<&'static str, usize>::new();
    if let Some(excluded) = explanation.get("excluded_candidates").and_then(Value::as_array) {
        for candidate in excluded.iter().filter_map(Value::as_str) {
            *counts.entry(safe_exclusion_reason(candidate)).or_default() += 1;
        }
    }
    counts.into_iter().map(|(reason, count)| ExcludedCandidateCount { reason, count }).collect()
}

fn safe_waiting_event_data(explanation: &Value) -> Value {
    json!({
        "reason": safe_dispatch_reason(explanation, false),
        "excluded_candidates": summarize_exclusions(explanation),
    })
}

fn project_dispatch_evaluation(
    state: String,
    explanation: &Value,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> DispatchEvaluationProjection {
    let reason = safe_dispatch_reason(explanation, state == "selected");
    let excluded_candidates = if state == "waiting" { summarize_exclusions(explanation) } else { Vec::new() };
    DispatchEvaluationProjection {
        state,
        reason,
        excluded_candidates,
        updated_at,
    }
}

/// Read only the latest selection result for a task and project its candidate details into safe aggregate categories.
pub async fn read_dispatch_evaluation(
    db: &sqlx::PgPool,
    repo_id: Uuid,
    task_id: Uuid,
) -> common::Result<Option<DispatchEvaluationProjection>> {
    let row = sqlx::query_as::<_, (String, Value, chrono::DateTime<chrono::Utc>)>(
        "SELECT state, explanation, updated_at FROM managed_dispatch_evaluation
         WHERE repo_id = $1 AND task_id = $2 ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(repo_id)
    .bind(task_id)
    .fetch_optional(db)
    .await
    .map_err(|error| common::Error::Other(error.to_string()))?;
    Ok(row.map(|(state, explanation, updated_at)| project_dispatch_evaluation(state, &explanation, updated_at)))
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct DiagnosticProjection {
    /// `present`, `none`, `not_loaded`, `unavailable`, or `manual`.
    pub status: &'static str,
    pub events: Vec<ManagedStartDiagnostic>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ManagedStartDiagnostic {
    pub seq: i32,
    pub run_id: Option<Uuid>,
    pub recorded_at: chrono::DateTime<chrono::Utc>,
    pub code: String,
    pub stage: String,
    pub retryable: bool,
    pub next_action: String,
    pub last_progress_at: Option<chrono::DateTime<chrono::Utc>>,
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn timestamp(data: &Value, key: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    data.get(key).and_then(Value::as_str)
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&chrono::Utc))
}

fn project_diagnostic(row: &metadata::agent_task_event::TaskHistoryEvent) -> Option<ManagedStartDiagnostic> {
    let data = &row.data;
    let code = data.get("code")?.as_str()?;
    let stage = data.get("stage")?.as_str()?;
    let retryable = data.get("retryable")?.as_bool()?;
    let next_action = data.get("next_action")?.as_str()?;
    Some(ManagedStartDiagnostic {
        seq: row.seq,
        run_id: row.run_id,
        recorded_at: row.recorded_at,
        code: code.to_owned(),
        stage: stage.to_owned(),
        retryable,
        next_action: next_action.to_owned(),
        last_progress_at: timestamp(data, "last_progress_at"),
        retry_at: timestamp(data, "retry_at"),
    })
}

fn safe_event_data(row: &metadata::agent_task_event::TaskHistoryEvent, diagnostic: Option<&ManagedStartDiagnostic>) -> Value {
    if row.kind == "waiting" && row.data.get("excluded_candidates").is_some() {
        return safe_waiting_event_data(&row.data);
    }
    if row.kind != "diagnostic" { return row.data.clone(); }
    match diagnostic {
        Some(diagnostic) => json!({
            "code": diagnostic.code, "stage": diagnostic.stage, "retryable": diagnostic.retryable,
            "next_action": diagnostic.next_action, "last_progress_at": diagnostic.last_progress_at,
            "retry_at": diagnostic.retry_at,
        }),
        None => json!({}),
    }
}

/// The run detail and the task history use one safe projection over the same durable events.
pub async fn read_run_diagnostics(
    tasks: &dyn AgentTaskRepository,
    task_id: Option<Uuid>,
    run_id: Uuid,
    managed: bool,
) -> common::Result<DiagnosticProjection> {
    if !managed { return Ok(DiagnosticProjection { status: "manual", events: Vec::new() }); }
    let Some(task_id) = task_id else { return Ok(DiagnosticProjection { status: "unavailable", events: Vec::new() }); };
    let mut after = 0;
    let mut diagnostics = Vec::new();
    let mut malformed = false;
    loop {
        let rows = tasks.history(task_id, after, MAX_PAGE_EVENTS).await?;
        if rows.is_empty() { break; }
        for row in rows.iter().filter(|row| row.kind == "diagnostic" && row.run_id == Some(run_id)) {
            match project_diagnostic(row) { Some(event) => diagnostics.push(event), None => malformed = true }
        }
        if rows.len() < MAX_PAGE_EVENTS as usize { break; }
        after = rows.last().map(|row| row.seq).unwrap_or(after);
    }
    let status = if !diagnostics.is_empty() { "present" } else if malformed { "unavailable" } else { "none" };
    Ok(DiagnosticProjection { status, events: diagnostics })
}

/// A page of the history of `task_id`. The caller has already decided that the reader may read the task.
pub async fn read_page(
    db: &sqlx::PgPool,
    tasks: &dyn AgentTaskRepository,
    repo_id: Uuid,
    task_id: Uuid,
    after_seq: Option<i32>,
    limit: Option<i64>,
) -> common::Result<TaskHistoryPage> {
    let limit = limit.unwrap_or(DEFAULT_PAGE_EVENTS).clamp(1, MAX_PAGE_EVENTS);
    let mut rows = tasks.history(task_id, after_seq.unwrap_or(0), limit + 1).await?;
    let more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let mut diagnostic_events = Vec::new();
    let mut malformed_diagnostic = false;
    let events: Vec<TaskHistoryEventOutput> = rows
        .into_iter()
        .map(|row| {
            let diagnostic = if row.kind == "diagnostic" { project_diagnostic(&row) } else { None };
            if row.kind == "diagnostic" {
                if let Some(event) = diagnostic.as_ref() { diagnostic_events.push(event.clone()); }
                else { malformed_diagnostic = true; }
            }
            let journal = row.run_id.and_then(|_| {
                let entries = row.journal_entries.unwrap_or(0);
                Some(RunJournalMark {
                    enabled: row.journal_enabled?,
                    incomplete: row.journal_incomplete.unwrap_or(false),
                    entries,
                    state: if entries > 0 { "written" } else { "not_written" },
                })
            });
            let data = safe_event_data(&row, diagnostic.as_ref());
            TaskHistoryEventOutput { seq: row.seq, kind: row.kind, run_id: row.run_id, actor: row.actor, data, recorded_at: row.recorded_at, diagnostic, journal }
        })
        .collect();
    let next_after_seq = more.then(|| events.last().map(|event| event.seq)).flatten();
    let status = if !diagnostic_events.is_empty() { "present" } else if malformed_diagnostic { "unavailable" } else if more { "not_loaded" } else { "none" };
    let dispatch_evaluation = read_dispatch_evaluation(db, repo_id, task_id).await?;
    Ok(TaskHistoryPage { task_id, events, diagnostics: DiagnosticProjection { status, events: diagnostic_events }, dispatch_evaluation, next_after_seq })
}

/// managed-agent-operability 2.2 (REQ-MAR-001): the task's whole current diagnostic picture in one
/// answer -- the chain's state with its honest `last_error` and retry time, the latest diagnostic
/// fact of every operation (found without paging through the history), and every run of the task
/// with a manual run marked as one. The same projection answers the REST route and the MCP tool,
/// so the surfaces cannot drift. Safe by construction: the facts carry the bounded diagnostic
/// fields only -- no catalog snapshot, no excluded-candidate detail (that stays behind the
/// dispatch-evaluation read), nothing raw from the events.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TaskDiagnostics {
    pub task_id: Uuid,
    pub task_status: String,
    pub chain: Option<ChainState>,
    pub facts: Vec<TaskStartDiagnostic>,
    pub runs: Vec<RunDiagnosticSummary>,
    /// managed-agent-operability 3.2 (REQ-MAR-002): the task's newest human recovery request,
    /// absent when none was ever made. The UI controls that ask for a stop read the same answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoverySummary>,
}

/// What a person asked to stop, why, and what the recovery ledger says about it -- `requested`,
/// `stopping`, `unknown` or `confirmed`. The newest row, so a confirmed one stays visible as
/// history after the task reopened; the state is always the ledger's own word, never an
/// invented outcome.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct RecoverySummary {
    pub id: Uuid,
    pub run_id: Uuid,
    pub status: String,
    pub reason: String,
    pub requester: String,
    pub requested_at: chrono::DateTime<chrono::Utc>,
}

/// The managed chain behind the task: what the durable intent says, and when the reserved retry
/// comes due. `None` when the task has no managed chain -- honestly absent, not an error.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ChainState {
    pub state: String,
    pub last_error: Option<String>,
    pub attempt: i32,
    pub profile_id: Option<String>,
    pub profile_version: Option<i32>,
    pub escalation_level: Option<i32>,
    /// When the chain's newest reserved retry comes due; absent when nothing is waiting.
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The newest diagnostic fact of one operation, as the run detail and the task history already
/// project it, with the operation it describes.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TaskStartDiagnostic {
    pub seq: i32,
    pub run_id: Option<Uuid>,
    pub observed_at: chrono::DateTime<chrono::Utc>,
    pub operation_key: String,
    pub code: String,
    pub stage: String,
    pub retryable: bool,
    pub next_action: String,
    pub last_progress_at: Option<chrono::DateTime<chrono::Utc>>,
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// One run of the task. `manual` marks a run the platform did not manage -- visible beside the
/// chain, never counted as its attempt. A `created` run stays `created` however old it is: age
/// never turns into an outcome here.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct RunDiagnosticSummary {
    pub id: Uuid,
    pub status: String,
    pub harness: String,
    pub manual: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The bound of facts a task's projection will ever assemble: the newest events are the current
/// picture; older ones are the history's business (`get_task_history`), reached by paging.
const MAX_TASK_FACTS: i64 = 256;

/// The caller has already decided that the reader may read the task.
pub async fn read_task_diagnostics(
    pool: &sqlx::PgPool,
    tasks: &dyn AgentTaskRepository,
    repo_id: Uuid,
    task_id: Uuid,
) -> common::Result<TaskDiagnostics> {
    let task = tasks.get(task_id).await?;
    let chain = sqlx::query_as::<_, (String, Option<String>, i32, Option<String>, Option<i32>, Option<i32>, Option<chrono::DateTime<chrono::Utc>>)>(
        "SELECT i.state, i.last_error, i.attempt, r.profile_id, r.profile_version, r.escalation_level, r.not_before \
           FROM managed_job_intent i \
           LEFT JOIN LATERAL (SELECT profile_id, profile_version, escalation_level, not_before \
                                FROM managed_job_retry WHERE intent_id = i.id ORDER BY attempt DESC LIMIT 1) r ON true \
          WHERE i.repo_id = $1 AND i.task_id = $2 \
          ORDER BY i.attempt DESC LIMIT 1",
    )
    .bind(repo_id).bind(task_id).fetch_optional(pool).await
    .map_err(|error| common::Error::Other(error.to_string()))?
    .map(|(state, last_error, attempt, profile_id, profile_version, escalation_level, retry_at)| ChainState {
        state, last_error, attempt, profile_id, profile_version, escalation_level, retry_at,
    });
    let rows = sqlx::query_as::<_, (i32, Option<Uuid>, chrono::DateTime<chrono::Utc>, Value)>(
        "SELECT seq, run_id, recorded_at, data FROM agent_task_event \
          WHERE task_id = $1 AND kind = 'diagnostic' ORDER BY seq DESC LIMIT $2",
    )
    .bind(task_id).bind(MAX_TASK_FACTS).fetch_all(pool).await
    .map_err(|error| common::Error::Other(error.to_string()))?;
    let mut newest_per_operation: BTreeMap<String, (i32, Option<Uuid>, chrono::DateTime<chrono::Utc>, Value)> = BTreeMap::new();
    for (seq, run_id, recorded_at, data) in rows {
        let operation = data.get("operation_key").and_then(Value::as_str).unwrap_or("").to_owned();
        newest_per_operation.entry(operation).or_insert((seq, run_id, recorded_at, data));
    }
    let mut facts: Vec<TaskStartDiagnostic> = newest_per_operation.into_iter().filter_map(|(operation, (seq, run_id, observed_at, data))| {
        Some(TaskStartDiagnostic {
            seq,
            run_id,
            observed_at,
            operation_key: operation,
            code: data.get("code")?.as_str()?.to_owned(),
            stage: data.get("stage")?.as_str()?.to_owned(),
            retryable: data.get("retryable")?.as_bool()?,
            next_action: data.get("next_action")?.as_str()?.to_owned(),
            last_progress_at: timestamp(&data, "last_progress_at"),
            retry_at: timestamp(&data, "retry_at"),
        })
    }).collect();
    facts.sort_by_key(|fact| fact.seq);
    let runs = sqlx::query_as::<_, (Uuid, String, String, chrono::DateTime<chrono::Utc>, Option<chrono::DateTime<chrono::Utc>>)>(
        "SELECT id, status, harness, created_at, finished_at FROM agent_run \
          WHERE repo_id = $1 AND agent_task_id = $2 ORDER BY created_at",
    )
    .bind(repo_id).bind(task_id).fetch_all(pool).await
    .map_err(|error| common::Error::Other(error.to_string()))?
    .into_iter().map(|(id, status, harness, created_at, finished_at)| RunDiagnosticSummary {
        id, status: status.clone(), manual: harness != "managed", harness, created_at, finished_at,
    }).collect();
    let recovery = sqlx::query_as::<_, (Uuid, Uuid, String, String, String, chrono::DateTime<chrono::Utc>)>(
        "SELECT id, run_id, status, reason, requester, created_at FROM managed_task_recovery \
          WHERE repo_id = $1 AND task_id = $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(repo_id).bind(task_id).fetch_optional(pool).await
    .map_err(|error| common::Error::Other(error.to_string()))?
    .map(|(id, run_id, status, reason, requester, requested_at)| RecoverySummary { id, run_id, status, reason, requester, requested_at });
    Ok(TaskDiagnostics { task_id, task_status: task.status.as_str().to_owned(), chain, facts, runs, recovery })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod dispatch_projection_tests {
    use super::*;



    #[test]
    fn dispatch_projection_aggregates_categories_without_candidate_or_credential_details() {
        let private_id = "private-profile@7";
        let private_credential = "vault://private-org/worker-token";
        let explanation = json!({
            "reason": "no_profile_for_stack: kotlin",
            "excluded_candidates": [
                format!("{private_id}:missing_capability:stack:kotlin"),
                format!("{private_id}:invalid_credential_ref:{private_credential}"),
                "another-profile@1:role_mismatch".to_owned(),
            ]
        });
        let projected = project_dispatch_evaluation("waiting".into(), &explanation, chrono::Utc::now());
        let serialized = serde_json::to_string(&projected).unwrap();
        assert_eq!(projected.reason, "no_profile_for_stack");
        assert_eq!(projected.excluded_candidates.len(), 3);
        assert!(!serialized.contains(private_id));
        assert!(!serialized.contains(private_credential));
        assert!(serialized.contains("credential_configuration"));
        assert!(serialized.contains("missing_capability"));
    }
}
