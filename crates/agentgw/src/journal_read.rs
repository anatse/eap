//! Reading a run's journal (`agent-images-and-run-journal` D13, REQ-ARJ-005). One page-reading function for both the REST route and the MCP
//! tool, so what a page holds cannot differ between the two; who may read is each channel's own check of reading the run, and is tested to be the same.

use metadata::{AgentRun, AgentRunRepository};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The most entries in a page, and the most bytes of bodies: a page of large entries ends early rather than carrying hundreds of megabytes.
pub const MAX_PAGE_ENTRIES: i64 = 200;
pub const DEFAULT_PAGE_ENTRIES: i64 = 50;
const MAX_PAGE_BYTES: i64 = 8 * 1024 * 1024;
/// A stored body is never read larger than the server's own limit plus the envelope.
const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;

/// What the run says about its own journal.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct JournalRunState {
    /// A journal was written for this run (the setting when it was created).
    pub enabled: bool,
    /// The worker could not record some entries; the journal is missing them from `first_missing_seq`.
    pub incomplete: bool,
    pub first_missing_seq: Option<i32>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct JournalEntryOutput {
    pub seq: i32,
    pub kind: String,
    pub round: Option<i32>,
    pub recorded_at: chrono::DateTime<chrono::Utc>,
    /// The entry was cut to the size limit; `original_size_bytes` is what it was.
    pub truncated: bool,
    pub original_size_bytes: i32,
    /// The masked body; `None` when the object could not be read back whole, and then `error` says so.
    pub body: Option<Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct JournalPage {
    pub run: JournalRunState,
    pub entries: Vec<JournalEntryOutput>,
    /// Pass this as `after_seq` for the next page; absent on the last page.
    pub next_after_seq: Option<i32>,
}

/// A page of the journal of `run` after `after_seq`. The caller has already decided that the reader may read the run.
pub async fn read_page(
    runs: &Arc<dyn AgentRunRepository>,
    blobs: &Arc<dyn storage::BlobStore>,
    run: &AgentRun,
    after_seq: Option<i32>,
    limit: Option<i64>,
) -> common::Result<JournalPage> {
    let state = JournalRunState { enabled: run.journal_enabled, incomplete: run.journal_first_missing_seq.is_some(), first_missing_seq: run.journal_first_missing_seq };
    let limit = limit.unwrap_or(DEFAULT_PAGE_ENTRIES).clamp(1, MAX_PAGE_ENTRIES);
    let rows = runs.journal_entries(run.id, after_seq.unwrap_or(0), limit + 1).await?;
    let more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    let mut entries = Vec::new();
    let mut bytes = 0i64;
    let mut cut_early = false;
    for row in rows.into_iter().take(usize::try_from(limit).unwrap_or(usize::MAX)) {
        bytes += i64::from(row.size_bytes);
        if !entries.is_empty() && bytes > MAX_PAGE_BYTES {
            cut_early = true;
            break;
        }
        let (body, error) = if row.deleted_at.is_some() {
            (None, Some("entry expired by retention policy".to_owned()))
        } else {
            match storage::read_verified(
                blobs.as_ref(),
                &row.blob_key,
                &row.content_sha256,
                u64::try_from(row.size_bytes).unwrap_or(0),
                MAX_BODY_BYTES,
            )
            .await
            {
                Ok(object) => match serde_json::from_slice::<Value>(&object) {
                    Ok(mut envelope) => (
                        Some(
                            envelope
                                .get_mut("body")
                                .map(Value::take)
                                .unwrap_or(Value::Null),
                        ),
                        None,
                    ),
                    Err(_) => (None, Some("the stored entry is not JSON".to_owned())),
                },
                Err(error) => (
                    None,
                    Some(format!(
                        "the stored entry could not be read back whole: {error}"
                    )),
                ),
            }
        };
        entries.push(JournalEntryOutput { seq: row.seq, kind: row.kind, round: row.round, recorded_at: row.recorded_at, truncated: row.truncated, original_size_bytes: row.original_size_bytes, body, error });
    }
    let next_after_seq = (more || cut_early).then(|| entries.last().map(|entry| entry.seq)).flatten();
    Ok(JournalPage { run: state, entries, next_after_seq })
}

/// For callers that hold only an id.
pub fn run_id_of(run: &AgentRun) -> Uuid {
    run.id
}
