//! Reading the history of a task (`agent-images-and-run-journal` D14, REQ-ATH-002). One page-building function for the REST route and the MCP
//! tool. A page carries the events of every run of the task and, per run event, only the *state* of the run's detailed journal; the journal
//! bodies stay behind the run's own reading route and tool, so the right to read a task never reads a prompt.

use metadata::AgentTaskRepository;
use serde::Serialize;
use serde_json::Value;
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
    /// Present on the events of a run.
    pub journal: Option<RunJournalMark>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TaskHistoryPage {
    pub task_id: Uuid,
    pub events: Vec<TaskHistoryEventOutput>,
    /// Pass this as `after_seq` for the next page; absent on the last page.
    pub next_after_seq: Option<i32>,
}

/// A page of the history of `task_id`. The caller has already decided that the reader may read the task.
pub async fn read_page(tasks: &dyn AgentTaskRepository, task_id: Uuid, after_seq: Option<i32>, limit: Option<i64>) -> common::Result<TaskHistoryPage> {
    let limit = limit.unwrap_or(DEFAULT_PAGE_EVENTS).clamp(1, MAX_PAGE_EVENTS);
    let mut rows = tasks.history(task_id, after_seq.unwrap_or(0), limit + 1).await?;
    let more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let events: Vec<TaskHistoryEventOutput> = rows
        .into_iter()
        .map(|row| {
            let journal = row.run_id.and_then(|_| {
                let entries = row.journal_entries.unwrap_or(0);
                Some(RunJournalMark {
                    enabled: row.journal_enabled?,
                    incomplete: row.journal_incomplete.unwrap_or(false),
                    entries,
                    state: if entries > 0 { "written" } else { "not_written" },
                })
            });
            TaskHistoryEventOutput { seq: row.seq, kind: row.kind, run_id: row.run_id, actor: row.actor, data: row.data, recorded_at: row.recorded_at, journal }
        })
        .collect();
    let next_after_seq = more.then(|| events.last().map(|event| event.seq)).flatten();
    Ok(TaskHistoryPage { task_id, events, next_after_seq })
}
