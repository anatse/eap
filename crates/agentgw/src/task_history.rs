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
