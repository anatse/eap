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

/// What the worker tells the platform when it could not record some entries (REQ-ARJ-006):
/// `PUT /repos/{id}/agent-runs/{run}/journal-state`. The run is then marked incomplete from that `seq`.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
pub struct JournalGap {
    pub first_missing_seq: i32,
}
