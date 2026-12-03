//! The worker's side of the detailed run journal (`agent-images-and-run-journal` D8-D13, REQ-ARJ-002, REQ-ARJ-006).
//!
//! Every entry is queued at the moment it happens, so the numbering follows the order of events, and a background task sends them one at a
//! time. A platform that does not answer costs the journal entries, never the run: each entry is retried a few times, a run of failures
//! stops the attempts, and what could not be recorded is reported at the end as a gap, from the first missing `seq`.

use agent_controller_core::journal::{JournalEntry, JournalGap};
use reqwest::Client;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicI32, Ordering},
    Arc,
};
use tokio::{
    sync::mpsc::{unbounded_channel, UnboundedSender},
    task::JoinHandle,
    time::{timeout, Duration},
};

#[cfg(not(test))]
const RETRY_DELAYS_MS: [u64; 3] = [250, 1_000, 3_000];
#[cfg(test)]
const RETRY_DELAYS_MS: [u64; 3] = [5, 5, 5];
/// After this many entries in a row that could not be recorded, the rest are not tried: they are counted as missing.
const GIVE_UP_AFTER: u32 = 5;
/// The most one entry sends; the server cuts at 1 MiB, this only keeps a runaway tool result off the wire.
const MAX_SEND_BYTES: usize = 8 * 1024 * 1024;
const KEPT_WHEN_CUT: usize = 1024 * 1024;
const FLUSH_TIMEOUT: Duration = Duration::from_secs(30);

struct Job {
    seq: i32,
    entry: JournalEntry,
}

/// What the sender and the worker both see.
#[derive(Default)]
struct Shared {
    /// The smallest `seq` that could not be recorded; 0 when none.
    first_missing: AtomicI32,
    /// The highest `seq` the platform acknowledged.
    acked: AtomicI32,
}

impl Shared {
    fn note_missing(&self, seq: i32) {
        let mut current = self.first_missing.load(Ordering::SeqCst);
        while current == 0 || seq < current {
            match self.first_missing.compare_exchange(current, seq, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }
}

pub(super) struct Journal {
    tx: Option<UnboundedSender<Job>>,
    /// The sender; it gives back the entries the platform would not take because the run was over.
    handle: Option<JoinHandle<Vec<Job>>>,
    next_seq: AtomicI32,
    round: AtomicI32,
    shared: Arc<Shared>,
    base: Option<Target>,
}

#[derive(Clone)]
struct Target {
    run_url: String,
    token: String,
    client: Client,
}

impl Journal {
    /// A journal that records nothing: the run's journal is off, or not yet asked about.
    pub(super) fn off() -> Self {
        Self { tx: None, handle: None, next_seq: AtomicI32::new(0), round: AtomicI32::new(0), shared: Arc::new(Shared::default()), base: None }
    }

    /// Asks the platform whether the run's journal is on (a snapshot taken when the run was created, REQ-ARJ-001) and, if it is, starts the
    /// sender. Asked once, here -- never per round. A platform that cannot say leaves the journal off: the run does not wait for it.
    pub(super) async fn start(platform_url: &str, repository_id: &str, run_id: &str, token: &str, tls_insecure: bool) -> Self {
        let run_url = format!("{platform_url}/repos/{repository_id}/agent-runs/{run_id}");
        let Ok(client) = Client::builder().danger_accept_invalid_certs(tls_insecure).timeout(Duration::from_secs(10)).build() else { return Self::off() };
        let asked = client.get(&run_url).basic_auth("git", Some(token)).send().await.and_then(reqwest::Response::error_for_status);
        let enabled = match asked {
            Ok(response) => response.json::<Value>().await.ok().and_then(|run| run.get("journal_enabled").and_then(Value::as_bool)).unwrap_or(false),
            Err(error) => {
                eprintln!("{}", json!({ "event": "journal_state_unknown", "error": error.to_string() }));
                false
            }
        };
        if !enabled {
            return Self::off();
        }
        let target = Target { run_url, token: token.to_owned(), client };
        let shared = Arc::new(Shared::default());
        let (tx, mut rx) = unbounded_channel::<Job>();
        let (sender_target, sender_shared) = (target.clone(), shared.clone());
        let handle = tokio::spawn(async move {
            let mut failures_in_a_row = 0u32;
            // Entries the run being over kept back: once one is, every later one would be, so they are not sent one by one.
            let mut kept_back = Vec::new();
            while let Some(job) = rx.recv().await {
                if !kept_back.is_empty() {
                    kept_back.push(job);
                    continue;
                }
                if failures_in_a_row >= GIVE_UP_AFTER {
                    sender_shared.note_missing(job.seq);
                    continue;
                }
                match send_entry(&sender_target, &job).await {
                    Sent::Recorded => {
                        failures_in_a_row = 0;
                        sender_shared.acked.fetch_max(job.seq, Ordering::SeqCst);
                    }
                    Sent::RunOver => kept_back.push(job),
                    Sent::NotRecorded => {
                        failures_in_a_row += 1;
                        sender_shared.note_missing(job.seq);
                    }
                }
            }
            kept_back
        });
        Self { tx: Some(tx), handle: Some(handle), next_seq: AtomicI32::new(0), round: AtomicI32::new(0), shared, base: Some(target) }
    }

    pub(super) fn enabled(&self) -> bool {
        self.tx.is_some()
    }

    #[cfg(test)]
    pub(super) fn capture_for_test() -> (Self, Arc<std::sync::Mutex<Vec<JournalEntry>>>) {
        let entries = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (tx, mut rx) = unbounded_channel::<Job>();
        let captured = entries.clone();
        let handle = tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                captured.lock().expect("journal test capture lock").push(job.entry);
            }
            Vec::new()
        });
        let shared = Arc::new(Shared::default());
        (Self { tx: Some(tx), handle: Some(handle), next_seq: AtomicI32::new(0), round: AtomicI32::new(0), shared, base: None }, entries)
    }

    /// The next model round: the request that starts it and the tool calls it asks for carry the same number.
    pub(super) fn begin_round(&self) -> i32 {
        self.round.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn current_round(&self) -> i32 {
        self.round.load(Ordering::SeqCst)
    }

    pub(super) fn cursor(&self) -> i32 {
        self.next_seq.load(Ordering::SeqCst)
    }

    /// Queues one entry. Never waits and never fails the caller.
    pub(super) fn record(&self, kind: &str, round: Option<i32>, body: Value) {
        let Some(tx) = &self.tx else { return };
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = tx.send(Job { seq, entry: JournalEntry { kind: kind.to_owned(), round, body: bounded(body) } });
    }

    /// Sends what is queued, then reports a gap if there is one. Bounded: a platform that went silent does not hold the run.
    ///
    /// A run can end under its worker: the platform ends a propose run inside `submit_proposal`, or the terminal transition goes out before
    /// the last entries are sent. The platform then refuses them as "the run is over". They are kept back, and here, when no more entries can
    /// be issued, the worker says the last `seq` it issued (the cursor); the platform takes entries up to it and none above, and the kept-back
    /// ones are sent again.
    pub(super) async fn finish(&mut self) {
        self.tx = None;
        let Some(handle) = self.handle.take() else { return };
        let kept_back = match timeout(FLUSH_TIMEOUT, handle).await {
            Ok(kept_back) => kept_back.unwrap_or_default(),
            Err(_) => {
                // Whatever was queued after the last acknowledgement is not known to be recorded.
                let queued = self.next_seq.load(Ordering::SeqCst);
                let acked = self.shared.acked.load(Ordering::SeqCst);
                if queued > acked {
                    self.shared.note_missing(acked + 1);
                }
                Vec::new()
            }
        };
        if let (Some(target), Some(first)) = (self.base.as_ref(), kept_back.first()) {
            let cursor = self.next_seq.load(Ordering::SeqCst);
            if put_state(target, &JournalGap { first_missing_seq: None, cursor: Some(cursor) }).await {
                for job in &kept_back {
                    if send_entry(target, job).await == Sent::Recorded {
                        self.shared.acked.fetch_max(job.seq, Ordering::SeqCst);
                    } else {
                        self.shared.note_missing(job.seq);
                    }
                }
            } else {
                eprintln!("{}", json!({ "event": "journal_cursor_not_reported", "cursor": cursor }));
                self.shared.note_missing(first.seq);
            }
        }
        let first_missing = self.shared.first_missing.load(Ordering::SeqCst);
        let (Some(target), true) = (self.base.as_ref(), first_missing > 0) else { return };
        if !put_state(target, &JournalGap { first_missing_seq: Some(first_missing), cursor: None }).await {
            eprintln!("{}", json!({ "event": "journal_gap_not_reported", "first_missing_seq": first_missing }));
        }
    }
}

/// How the platform took one entry.
#[derive(Debug, PartialEq, Eq)]
enum Sent {
    Recorded,
    /// Not recorded: refused, or the store did not answer after the retries.
    NotRecorded,
    /// The run is over and the platform takes entries only up to the cursor the worker announces (see `Journal::finish`).
    RunOver,
}

/// One entry to the platform, retried for a failure that may pass (the store is busy or down); not for one that will not (the entry is refused).
async fn send_entry(target: &Target, job: &Job) -> Sent {
    for attempt in 0..=RETRY_DELAYS_MS.len() {
        let sent = target.client.put(format!("{}/journal/{}", target.run_url, job.seq)).basic_auth("git", Some(&target.token)).json(&job.entry).send().await;
        match sent {
            Ok(response) if response.status().is_success() => return Sent::Recorded,
            Ok(response) if response.status().as_u16() == 409 => {
                // Other conflicts (an entry that holds different content, a run without a journal) will not pass; "the run is over" will, once the cursor is said.
                let status = response.status().as_u16();
                let text = response.text().await.unwrap_or_default();
                if text.contains("the run is over") {
                    return Sent::RunOver;
                }
                eprintln!("{}", json!({ "event": "journal_entry_refused", "seq": job.seq, "status": status }));
                return Sent::NotRecorded;
            }
            Ok(response) if !matches!(response.status().as_u16(), 408 | 429 | 500..=599) => {
                eprintln!("{}", json!({ "event": "journal_entry_refused", "seq": job.seq, "status": response.status().as_u16() }));
                return Sent::NotRecorded;
            }
            _ => {}
        }
        if let Some(delay) = RETRY_DELAYS_MS.get(attempt) {
            tokio::time::sleep(Duration::from_millis(*delay)).await;
        }
    }
    eprintln!("{}", json!({ "event": "journal_entry_not_recorded", "seq": job.seq }));
    Sent::NotRecorded
}

/// Says something about the journal to the platform (`PUT .../journal-state`), retried like an entry. `true` when the platform took it.
async fn put_state(target: &Target, state: &JournalGap) -> bool {
    for attempt in 0..=RETRY_DELAYS_MS.len() {
        let sent = target.client.put(format!("{}/journal-state", target.run_url)).basic_auth("git", Some(&target.token)).json(state).send().await.and_then(reqwest::Response::error_for_status);
        if sent.is_ok() {
            return true;
        }
        if let Some(delay) = RETRY_DELAYS_MS.get(attempt) {
            tokio::time::sleep(Duration::from_millis(*delay)).await;
        }
    }
    false
}

/// A body too large to send is cut here, saying so; the server cuts what is left to its own limit.
fn bounded(body: Value) -> Value {
    let text = body.to_string();
    if text.len() <= MAX_SEND_BYTES {
        return body;
    }
    let mut end = KEPT_WHEN_CUT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({ "truncated_by_worker": true, "original_size_bytes": text.len(), "content": &text[..end] })
}
