//! The wire format of the detailed run journal (`agent-images-and-run-journal` D8-D13), shared by the worker that writes it and the
//! server that takes it, so the two cannot drift into two copies of one JSON shape.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The kinds of entry a run records (D8).
pub const KINDS: [&str; 4] = ["model_request", "model_response", "tool_call", "note"];

/// One entry as the worker sends it: `PUT /repos/{id}/agent-runs/{run}/journal/{seq}`.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct JournalEntry {
    pub kind: String,
    /// The model round the entry belongs to; a tool call carries the round of the model request that asked for it.
    #[serde(default)]
    pub round: Option<i32>,
    pub body: Value,
}

/// What the worker tells the platform about its journal: `PUT /repos/{id}/agent-runs/{run}/journal-state`.
/// `first_missing_seq`: it could not record entries from that `seq` (REQ-ARJ-006); the run is then marked incomplete from it.
/// `cursor`: the last `seq` it issued, said when the run ended under it; a run that is over takes entries up to the cursor and none above.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct JournalGap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_missing_seq: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<i32>,
}
