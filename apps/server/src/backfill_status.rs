//! Aggregated visibility into the six startup index backfills
//! (`REQ-OPS-007`, task 2.2 of the `backfill-resource-budget-at-scale`
//! change) — the one place an operator can ask "is this node still doing
//! startup work, and if so what?" without running SQL against
//! `semantic_projection_coverage` or any other indexer-private table.
//!
//! **Why this module exists at all.** The night of 2026-09-06/07
//! (`openspec/changes/backfill-resource-budget-at-scale/design.md` §3) was
//! spent guessing whether a flat 340% CPU for 140 seconds meant "one slow
//! batch" or "hung", because the only observable was a counter in an
//! internal table and the only log lines were `spawn_index_backfill`'s own
//! start/finish pair — nothing in between, and nothing aggregate. This
//! module is the observability half that §4 of that document named as the
//! first thing any serious fix needs.
//!
//! # What is tracked, and why not the semaphore
//!
//! All six sweeps share one [`tokio::sync::Semaphore`] (`backfill_gate` in
//! `main`, sized by `index_backfill_concurrency`, default 1), so at most a
//! handful run at a time and the rest wait. `Semaphore` deliberately
//! exposes neither its permit holders nor its waiter list — there is no
//! `who_holds_it()` to call.
//!
//! Rather than reach into the semaphore, [`spawn_index_backfill`] *brackets*
//! it: a sweep's phase moves to [`Phase::Running`] only after
//! `acquire_owned()` has returned, and to [`Phase::Finished`] before the
//! permit is dropped. The phase ledger is therefore not an approximation of
//! the semaphore's state — it is a strictly conservative recording of it,
//! and the invariant "no more sweeps are `Running` than the gate has
//! permits" holds at every instant. `Queued` is exactly "spawned, not yet
//! admitted". That invariant is what
//! `no_more_sweeps_run_at_once_than_the_gate_allows` asserts against a real
//! gate and real tasks.
//!
//! **`queued` is registration order, not admission order.** The six sweeps
//! register synchronously, in `main`'s own source order, so the list is
//! stable and readable. It is *not* a prediction of which sweep the
//! semaphore will admit next: each sweep reaches `acquire_owned()` from its
//! own `tokio::spawn`ed task, so the order in which they enter the
//! semaphore's (fair, FIFO) wait queue is whatever the scheduler produced,
//! which this module does not observe and does not claim to.
//!
//! # Why registration is synchronous
//!
//! [`spawn_index_backfill`] registers the sweep on the calling thread,
//! before `tokio::spawn`. If it registered inside the spawned task instead,
//! there would be a window right after startup — precisely the moment an
//! operator watching a rolling restart polls — where the endpoint reported
//! an empty sweep list, i.e. "no startup work in progress", while six
//! sweeps were about to run. A diagnostic that lies exactly when it is
//! consulted is worse than none.
//!
//! # What "repositories remaining" means here
//!
//! The six sweeps are not six comparable full scans; §6.1 of the change's
//! `design.md` measured the spread and this module encodes it as
//! [`CostClass`]. A plain sum over "repositories not yet visited" is
//! genuinely misleading: at N=513 it can read "1500 remaining" when 1026 of
//! those are three index lookups apiece that clear in milliseconds and only
//! one sweep's share represents real per-file embedding work.
//!
//! So the payload never leads with a single number:
//!
//! * [`BackfillStatus::startup_work_in_progress`] is the boolean that
//!   actually answers `REQ-OPS-007`'s scenario question. It needs no
//!   interpretation and cannot be misread.
//! * [`BackfillStatus::repositories_remaining`] is the plain sum the
//!   requirement asks for, kept because it is what was asked for — but it
//!   never appears without the next field.
//! * [`BackfillStatus::repositories_remaining_dominant`] restricts that sum
//!   to [`CostClass::PerFile`] sweeps, the only ones whose remaining count
//!   predicts wall-clock time to idle.
//! * Every sweep carries its own `cost_class`, so the sum is decomposable
//!   rather than something to take on faith.
//!
//! [`CostClass`] is a *static, worst-case* declaration of the shape of a
//! sweep's work, not a claim about how much work there is on this
//! particular restart. `code-search` is `PerFile` even though §6.1 found it
//! returns in O(1) on a warm index: on a genuinely cold index it walks every
//! tree, and the honest way to express "warm" is at runtime — it reports a
//! total of 0 repositories and finishes immediately, so it contributes 0 to
//! both sums without the class having to lie about it.
//!
//! # REST *and* log, with a division of labour
//!
//! [`get_backfill_status`] (`GET /cluster/backfills`) is the primary
//! surface: the operator's question is about state *now*, and a log is a
//! stream, not a state — answering "is it still busy?" from logs means
//! reconstructing the current phase of six sweeps by scrolling, which is the
//! reconstruction work `REQ-OPS-007` exists to abolish. Polling the endpoint
//! twice and watching `repositories_processed` move is also the direct
//! answer to the "working or hung?" ambiguity that §3 could not resolve.
//!
//! The log lines survive anyway, now carrying the aggregate, because a REST
//! endpoint on a process that has already exited answers nothing — and
//! during a rolling restart the node whose behaviour you want to explain is
//! quite often the one that just went away. So: REST for state, log for
//! post-mortem.
//!
//! # Scope: this is one node's state
//!
//! Unlike its neighbour `GET /cluster/nodes`, which reads shared Postgres,
//! everything here is per-process, in-memory, and dies with the process.
//! The payload therefore carries `node_id`, and a caller behind a load
//! balancer must assume it was answered by an arbitrary node. This is not a
//! gap to be closed by routing: `ARCHITECTURE.md` §4.3 has no sticky
//! routing, so a `/cluster/nodes/{id}/backfills` path would be a route this
//! deployment shape cannot honour. An operator watching a rolling restart
//! scrapes the node they just restarted, directly, which is what they were
//! going to do regardless.

use crate::authn;
use crate::state::AppState;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use std::future::Future;
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Sentinel for the `AtomicI64` fields that are genuinely "not known yet"
/// rather than zero — a sweep that has listed zero repositories and a sweep
/// that has not listed yet are different states, and conflating them is
/// exactly the misreading this module is here to prevent.
const UNSET: i64 = -1;

/// The shape of a sweep's work, as measured in `design.md` §6.1.
///
/// Static and worst-case: it says how cost scales if there is work to do,
/// never how much work this restart actually has. See this module's own doc
/// for why `code-search` is `PerFile` despite usually finishing in O(1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CostClass {
    /// Walks every repository's tree and does per-file work (reading blobs,
    /// embedding). `semantic-file` is the sweep §6.1 found dominates every
    /// restart; `code-search` has the same shape on a cold index.
    PerFile,
    /// One cheap index lookup per repository, and for most repositories the
    /// lookup returns nothing and the repository is skipped
    /// (`semantic-specification`, `semantic-architecture`,
    /// `semantic-merge-request`).
    PerRepositoryQuery,
    /// Does not iterate repositories at all — `semantic-decision` reads
    /// `decision_record` once, whole.
    Constant,
}

/// Where a sweep is relative to the shared gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Spawned, waiting for a permit.
    Queued,
    /// Holds a permit and is running.
    Running,
    /// Ran to completion; the permit is released.
    Finished,
    /// The gate was closed before this sweep was ever admitted. Only
    /// reachable on shutdown, and reported rather than silently dropped so
    /// "one sweep never ran" cannot look like "all six finished".
    Abandoned,
}

impl Phase {
    fn from_code(code: u8) -> Self {
        match code {
            1 => Phase::Running,
            2 => Phase::Finished,
            3 => Phase::Abandoned,
            _ => Phase::Queued,
        }
    }

    fn code(self) -> u8 {
        match self {
            Phase::Queued => 0,
            Phase::Running => 1,
            Phase::Finished => 2,
            Phase::Abandoned => 3,
        }
    }
}

/// One sweep's live state. Cheap enough to touch once per repository:
/// everything is a plain atomic, and nothing here takes a lock.
///
/// **Memory ordering.** `repositories_processed` is `Relaxed` — it is a
/// monotonic diagnostic counter, and a snapshot that is a few repositories
/// behind is harmless. `phase` is the synchronisation point: it is stored
/// with `Release` *after* the counters it describes and loaded with
/// `Acquire` *before* them, so a reader that sees `Finished` is guaranteed
/// to see that sweep's final `indexed` and `repositories_processed` too. A
/// half-written "finished" row is the one inconsistency that would read as a
/// bug rather than as staleness, so it is the one this pays to prevent.
pub struct SweepProgress {
    name: &'static str,
    cost_class: CostClass,
    phase: AtomicU8,
    /// Repositories this sweep intends to visit, once it has listed them;
    /// [`UNSET`] before that. Always [`UNSET`] for [`CostClass::Constant`].
    repositories_total: AtomicI64,
    repositories_processed: AtomicUsize,
    /// The sweep's own return value (entities indexed), once finished.
    indexed: AtomicI64,
    registered_at: Instant,
    started_at_ms: AtomicI64,
    finished_at_ms: AtomicI64,
}

impl SweepProgress {
    fn new(name: &'static str, cost_class: CostClass) -> Self {
        Self {
            name,
            cost_class,
            phase: AtomicU8::new(Phase::Queued.code()),
            repositories_total: AtomicI64::new(UNSET),
            repositories_processed: AtomicUsize::new(0),
            indexed: AtomicI64::new(UNSET),
            registered_at: Instant::now(),
            started_at_ms: AtomicI64::new(UNSET),
            finished_at_ms: AtomicI64::new(UNSET),
        }
    }

    /// A handle attached to no registry, for call sites that run a backfill
    /// outside the startup path and have no registry to register with.
    ///
    /// `#[cfg(test)]` because today that set is exactly the tests: every
    /// production caller goes through [`spawn_index_backfill`], which
    /// registers. If an on-demand replay route ever lands, this is the
    /// constructor it wants and the attribute is what should come off.
    #[cfg(test)]
    pub fn detached(name: &'static str, cost_class: CostClass) -> Arc<Self> {
        Arc::new(Self::new(name, cost_class))
    }

    /// Records how many repositories this sweep will visit. Called once, as
    /// soon as the sweep has its list — which is also the moment
    /// `repositories_remaining` stops being an estimate for this sweep and
    /// becomes a fact.
    pub fn set_repositories_total(&self, total: usize) {
        self.repositories_total.store(i64::try_from(total).unwrap_or(i64::MAX), Ordering::Relaxed);
    }

    /// Marks one repository of this sweep's list as visited when the
    /// returned guard drops.
    ///
    /// A guard rather than a plain `processed += 1` at the end of the loop
    /// body because every one of these loops skips repositories with
    /// `continue` (no HEAD, no refs, a failed lookup) — and a skipped
    /// repository *is* a finished repository as far as "how much is left"
    /// goes. A tail call would silently miss exactly those paths and the
    /// counter would stall on a sweep that was in fact progressing
    /// normally, reproducing the "working or hung?" ambiguity this module
    /// exists to remove. Drop runs on `continue`, on `break`, and on an
    /// early `return` alike.
    pub fn repository_step(&self) -> RepositoryStep<'_> {
        RepositoryStep { progress: self }
    }

    fn started(&self) {
        self.started_at_ms.store(self.elapsed_ms(), Ordering::Relaxed);
        self.phase.store(Phase::Running.code(), Ordering::Release);
    }

    fn finished(&self, indexed: usize) {
        self.indexed.store(i64::try_from(indexed).unwrap_or(i64::MAX), Ordering::Relaxed);
        self.finished_at_ms.store(self.elapsed_ms(), Ordering::Relaxed);
        self.phase.store(Phase::Finished.code(), Ordering::Release);
    }

    fn abandoned(&self) {
        self.finished_at_ms.store(self.elapsed_ms(), Ordering::Relaxed);
        self.phase.store(Phase::Abandoned.code(), Ordering::Release);
    }

    fn elapsed_ms(&self) -> i64 {
        i64::try_from(self.registered_at.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn snapshot(&self) -> SweepSnapshot {
        // Acquire first: see this type's own ordering note for why the
        // phase load has to come before the counters it vouches for.
        let phase = Phase::from_code(self.phase.load(Ordering::Acquire));
        let total = match self.repositories_total.load(Ordering::Relaxed) {
            UNSET => None,
            total => u64::try_from(total).ok(),
        };
        let processed = self.repositories_processed.load(Ordering::Relaxed) as u64;
        let indexed = match self.indexed.load(Ordering::Relaxed) {
            UNSET => None,
            indexed => u64::try_from(indexed).ok(),
        };
        let started_at_ms = match self.started_at_ms.load(Ordering::Relaxed) {
            UNSET => None,
            ms => Some(ms),
        };
        let finished_at_ms = match self.finished_at_ms.load(Ordering::Relaxed) {
            UNSET => None,
            ms => Some(ms),
        };
        let now_ms = self.elapsed_ms();
        let waited_for_ms = u64::try_from(started_at_ms.unwrap_or(now_ms)).unwrap_or(0);
        let running_for_ms = started_at_ms.map(|started| {
            let until = finished_at_ms.unwrap_or(now_ms);
            u64::try_from(until.saturating_sub(started)).unwrap_or(0)
        });

        SweepSnapshot {
            name: self.name,
            cost_class: self.cost_class,
            phase,
            repositories_total: total,
            repositories_processed: processed,
            repositories_remaining: total.map(|total| total.saturating_sub(processed)),
            indexed,
            waited_for_ms,
            running_for_ms,
        }
    }
}

/// Increments a sweep's processed-repository counter on drop. See
/// [`SweepProgress::repository_step`] for why the increment is a drop and
/// not a statement.
pub struct RepositoryStep<'a> {
    progress: &'a SweepProgress,
}

impl Drop for RepositoryStep<'_> {
    fn drop(&mut self) {
        self.progress.repositories_processed.fetch_add(1, Ordering::Relaxed);
    }
}

/// Every sweep this process has spawned, in registration order.
///
/// The `Mutex` is taken only on registration (six times per process) and on
/// a snapshot (whenever an operator polls) — never on the per-repository
/// path, which touches only the atomics inside an already-held
/// [`SweepProgress`].
pub struct BackfillRegistry {
    /// Mirrors `backfill_gate`'s permit count so the payload can say what
    /// the observed concurrency is being compared against. Defaults to
    /// `config.rs`'s own default of 1; `main` overwrites it with the real
    /// configured value at the moment it constructs the gate.
    concurrency_limit: AtomicUsize,
    sweeps: Mutex<Vec<Arc<SweepProgress>>>,
}

impl Default for BackfillRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BackfillRegistry {
    pub fn new() -> Self {
        Self { concurrency_limit: AtomicUsize::new(1), sweeps: Mutex::new(Vec::new()) }
    }

    pub fn set_concurrency_limit(&self, limit: usize) {
        self.concurrency_limit.store(limit, Ordering::Relaxed);
    }

    /// Registers a sweep in [`Phase::Queued`] and hands back its handle.
    pub fn register(&self, name: &'static str, cost_class: CostClass) -> Arc<SweepProgress> {
        let progress = Arc::new(SweepProgress::new(name, cost_class));
        // A poisoned lock here means a previous holder panicked while
        // holding it. The data behind it is a plain `Vec` of `Arc`s with no
        // invariant a panic could have broken halfway, and this crate denies
        // `unwrap_used`/`panic` — recovering the guard is both correct and
        // the only non-panicking option.
        self.sweeps.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::clone(&progress));
        progress
    }

    fn sweep_snapshots(&self) -> Vec<SweepSnapshot> {
        self.sweeps.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|s| s.snapshot()).collect()
    }

    /// This node's whole backfill picture.
    ///
    /// `repositories_in_database` is the enrichment the in-memory ledger
    /// cannot supply: a sweep that is still `Queued` has not listed its
    /// repositories yet, so its own `repositories_total` is `None`, and
    /// without an outside estimate the aggregate would report "0 remaining"
    /// while the dominant sweep sat queued behind five others — an
    /// understatement every bit as misleading as the naive sum this design
    /// avoids. Pass `None` from callers that must not hit the database (the
    /// transition log); the aggregate then reports `None` rather than
    /// guessing.
    pub fn status(&self, node_id: &str, repositories_in_database: Option<u64>) -> BackfillStatus {
        let sweeps = self.sweep_snapshots();
        let concurrency_limit = self.concurrency_limit.load(Ordering::Relaxed) as u64;

        let running: Vec<&'static str> =
            sweeps.iter().filter(|s| s.phase == Phase::Running).map(|s| s.name).collect();
        let queued: Vec<&'static str> =
            sweeps.iter().filter(|s| s.phase == Phase::Queued).map(|s| s.name).collect();
        let startup_work_in_progress = !running.is_empty() || !queued.is_empty();

        let mut remaining_total: Option<u64> = Some(0);
        let mut remaining_dominant: Option<u64> = Some(0);
        for sweep in &sweeps {
            let sweep_remaining = match sweep.phase {
                // Done is done, whatever it did or didn't list.
                Phase::Finished | Phase::Abandoned => Some(0),
                // A sweep that does not iterate repositories never
                // contributes to a repository count, in any phase.
                _ if sweep.cost_class == CostClass::Constant => Some(0),
                // Listed already: a fact.
                _ if sweep.repositories_total.is_some() => sweep.repositories_remaining,
                // Queued, or running but not yet past its own listing call:
                // an estimate, and only if we were given one.
                _ => repositories_in_database,
            };
            remaining_total = add(remaining_total, sweep_remaining);
            if sweep.cost_class == CostClass::PerFile {
                remaining_dominant = add(remaining_dominant, sweep_remaining);
            }
        }

        BackfillStatus {
            node_id: node_id.to_string(),
            concurrency_limit,
            startup_work_in_progress,
            running,
            queued,
            repositories_in_database,
            repositories_remaining: remaining_total,
            repositories_remaining_dominant: remaining_dominant,
            sweeps,
        }
    }
}

/// `None` is "unknown", and unknown poisons the sum — reporting a partial
/// total as if it were the whole one is the failure mode this whole design
/// is organised against.
fn add(acc: Option<u64>, next: Option<u64>) -> Option<u64> {
    match (acc, next) {
        (Some(acc), Some(next)) => Some(acc.saturating_add(next)),
        _ => None,
    }
}

/// One sweep, as reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SweepSnapshot {
    pub name: &'static str,
    pub cost_class: CostClass,
    pub phase: Phase,
    /// `None` until the sweep has listed its repositories; always `None` for
    /// [`CostClass::Constant`], which never has a repository list.
    pub repositories_total: Option<u64>,
    pub repositories_processed: u64,
    /// `None` exactly when `repositories_total` is.
    pub repositories_remaining: Option<u64>,
    /// The sweep's own indexed-entity count, once it has finished.
    pub indexed: Option<u64>,
    /// How long this sweep waited for a permit — still climbing while
    /// `Queued`, frozen at its final value afterwards. A large value here
    /// with a healthy `running_for_ms` on some other sweep is the normal,
    /// expected picture at `index_backfill_concurrency=1`, not a fault.
    pub waited_for_ms: u64,
    /// How long this sweep has held (or held) its permit. `None` while
    /// `Queued`. This is the number to watch against
    /// `repositories_processed` when deciding "slow or hung".
    pub running_for_ms: Option<u64>,
}

/// One node's aggregate backfill state — the body of `GET
/// /cluster/backfills`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackfillStatus {
    /// Which process answered. Per-process state behind a load balancer
    /// with no sticky routing — see this module's own doc.
    pub node_id: String,
    /// `backfill_gate`'s permit count (`APP_INDEX_BACKFILL_CONCURRENCY`).
    pub concurrency_limit: u64,
    /// **The answer to `REQ-OPS-007`'s question.** True while any sweep is
    /// queued or running. A boolean because it is the one form of this
    /// answer that cannot be misread.
    pub startup_work_in_progress: bool,
    /// The sweeps currently holding a permit. Never longer than
    /// `concurrency_limit`.
    pub running: Vec<&'static str>,
    /// The sweeps still waiting, in **registration** order — not a
    /// prediction of admission order. See this module's own doc.
    pub queued: Vec<&'static str>,
    /// `SELECT count(*) FROM repository` at the time of the request; `None`
    /// if that query failed, which degrades the two sums below to `None`
    /// rather than the whole response to a 500.
    pub repositories_in_database: Option<u64>,
    /// The plain sum `REQ-OPS-007` asks for, across all sweeps. Read it
    /// only together with the next field: it mixes per-file work with index
    /// lookups that clear in milliseconds.
    pub repositories_remaining: Option<u64>,
    /// The same sum restricted to [`CostClass::PerFile`] sweeps — the part
    /// that actually predicts time to idle.
    pub repositories_remaining_dominant: Option<u64>,
    pub sweeps: Vec<SweepSnapshot>,
}

/// Runs one cold-start index replay at a time by default. The source walks
/// and embedding calls are individually bounded, but launching all replay
/// types together multiplies their temporary Git/Tantivy/ONNX allocations.
/// The semaphore keeps that bound meaningful while retaining an explicit
/// operator escape hatch for larger nodes.
///
/// `build` receives the sweep's freshly registered progress handle and
/// returns the backfill future, so the handle reaches both the sweep (which
/// reports per-repository progress through it) and this bracket (which owns
/// the phase transitions). It runs synchronously, before `tokio::spawn`, so
/// the sweep is visible as `Queued` the instant `main` asks for it — see
/// this module's own doc on why that window matters.
pub fn spawn_index_backfill<B, F>(
    gate: Arc<tokio::sync::Semaphore>,
    registry: Arc<BackfillRegistry>,
    name: &'static str,
    cost_class: CostClass,
    build: B,
) where
    B: FnOnce(Arc<SweepProgress>) -> F,
    F: Future<Output = usize> + Send + 'static,
{
    let progress = registry.register(name, cost_class);
    let backfill = build(Arc::clone(&progress));
    tokio::spawn(async move {
        let permit = match gate.acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                progress.abandoned();
                tracing::warn!(backfill = name, "index backfill gate was closed before the replay started");
                return;
            }
        };
        // Only now, with the permit actually in hand — this ordering is
        // what makes `running` a true reading of the gate rather than a
        // guess about it.
        progress.started();
        log_aggregate(&registry, name, "index backfill started");

        let indexed = backfill.await;

        // ...and the mirror on the way out: finish the ledger entry before
        // the permit is released, so no observer can ever see a permit held
        // by nobody.
        progress.finished(indexed);
        log_aggregate(&registry, name, "index backfill finished");
        drop(permit);
    });
}

/// The post-mortem half of this module: the same aggregate the endpoint
/// serves, minus the database enrichment (logging must not issue queries),
/// on every phase transition. Twelve lines per process lifetime, and the
/// only record that survives the process.
fn log_aggregate(registry: &BackfillRegistry, name: &'static str, message: &'static str) {
    let status = registry.status("", None);
    tracing::info!(
        backfill = name,
        running = %status.running.join(","),
        queued = %status.queued.join(","),
        startup_work_in_progress = status.startup_work_in_progress,
        repositories_remaining_dominant = ?status.repositories_remaining_dominant,
        "{}",
        message
    );
}

/// `GET /cluster/backfills` — this node's aggregate startup-backfill state.
///
/// Any authenticated caller may read it, the same "not resource/org-scoped,
/// just needs a real identity" gate `cluster_membership::list_nodes` and
/// `audit::list_audit_events` already use: this is operational visibility,
/// not a resource with an owner.
///
/// A failed repository count is logged and degraded to `None` rather than
/// turned into a 500, unlike `list_nodes` — there the query *is* the
/// payload, here it is one enrichment field on top of an in-memory answer
/// that is still completely valid. An endpoint whose whole purpose is to be
/// useful while something is wrong should not be the next thing to fail.
pub async fn get_backfill_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    let repositories_in_database = match sqlx::query_scalar::<_, i64>("SELECT count(*) FROM repository")
        .fetch_one(&state.db_pool)
        .await
    {
        Ok(count) => u64::try_from(count).ok(),
        Err(e) => {
            tracing::warn!(error = %e, "backfill status: repository count failed, reporting remaining counts as unknown");
            None
        }
    };
    Json(state.backfills.status(&state.node_id, repositories_in_database)).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::oneshot;
    use tokio::sync::Semaphore;

    /// Polls `condition` until it holds or the deadline passes. Backfills
    /// are real spawned tasks racing a real semaphore, so "wait for the
    /// scheduler to get there" is genuine, not a mock — but it must fail
    /// loudly rather than hang a test run.
    async fn wait_until(label: &str, mut condition: impl FnMut() -> bool) {
        // Generous on purpose: the whole suite runs these against a real
        // scheduler on a machine already saturated by several hundred other
        // tests, and a deadline tuned to an idle run is a flake generator.
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("timed out waiting for: {label}");
    }

    /// Registers one sweep through the real `spawn_index_backfill`, parked
    /// on its own channel so the test decides when it finishes.
    fn spawn_parked_sweep(
        registry: &Arc<BackfillRegistry>,
        gate: &Arc<Semaphore>,
        name: &'static str,
    ) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel::<()>();
        spawn_index_backfill(Arc::clone(gate), Arc::clone(registry), name, CostClass::PerFile, |progress| async move {
            progress.set_repositories_total(10);
            let _ = rx.await;
            for _ in 0..10 {
                let _step = progress.repository_step();
            }
            7
        });
        tx
    }

    /// Spawns `names` and returns their senders in registration order.
    ///
    /// Only for assertions that hold **whatever order the gate admits
    /// them in** — see `one_sweep_runs_...` for why a test that wants a
    /// specific sweep to hold the permit must establish that rather than
    /// assume it.
    fn spawn_parked_sweeps(
        registry: &Arc<BackfillRegistry>,
        gate: &Arc<Semaphore>,
        names: &[&'static str],
    ) -> Vec<oneshot::Sender<()>> {
        names.iter().map(|name| spawn_parked_sweep(registry, gate, name)).collect()
    }

    #[tokio::test]
    async fn one_sweep_runs_and_the_rest_are_reported_queued_until_it_finishes() {
        let registry = Arc::new(BackfillRegistry::new());
        let gate = Arc::new(Semaphore::new(1));

        // `sweep-a` is spawned alone and *established* as the permit holder
        // before the other two exist. Spawning all three and asserting that
        // `sweep-a` won would be asserting registration order equals
        // admission order — precisely what this module's own doc says it
        // does not promise, and what the scheduler is free to violate on a
        // loaded machine.
        let release_a = spawn_parked_sweep(&registry, &gate, "sweep-a");
        wait_until("sweep-a to hold the permit", || registry.status("node", Some(0)).running == vec!["sweep-a"]).await;

        let release_b = spawn_parked_sweep(&registry, &gate, "sweep-b");
        let release_c = spawn_parked_sweep(&registry, &gate, "sweep-c");

        // Registration is synchronous, so b and c are visible as queued
        // startup work immediately, without waiting to be scheduled.
        let at_spawn = registry.status("node", Some(0));
        assert!(at_spawn.startup_work_in_progress, "three spawned sweeps must read as startup work in progress");
        assert_eq!(at_spawn.sweeps.len(), 3);
        assert_eq!(at_spawn.running, vec!["sweep-a"], "the gate admits one sweep, and it is reported by name");
        assert_eq!(
            at_spawn.queued,
            vec!["sweep-b", "sweep-c"],
            "the other two must be reported as queued behind it, in registration order"
        );
        assert_eq!(at_spawn.concurrency_limit, 1);

        // Hand the permit on. Which of b/c the semaphore admits next is its
        // choice, not this test's -- so assert the shape (one running, one
        // queued), not the name.
        release_a.send(()).unwrap();
        wait_until("sweep-a to hand the permit on", || {
            let status = registry.status("node", Some(0));
            status.running.len() == 1 && status.queued.len() == 1
        })
        .await;
        let second = registry.status("node", Some(0));
        assert!(
            !second.running.contains(&"sweep-a"),
            "the finished sweep must have released the permit, got {:?}",
            second.running
        );
        assert!(second.startup_work_in_progress);

        release_b.send(()).unwrap();
        release_c.send(()).unwrap();

        wait_until("every sweep to finish", || !registry.status("node", Some(0)).startup_work_in_progress).await;
        let done = registry.status("node", Some(0));
        assert!(done.running.is_empty(), "nothing may still be running once all sweeps finished");
        assert!(done.queued.is_empty(), "nothing may still be queued once all sweeps finished");
        assert_eq!(done.repositories_remaining, Some(0), "a finished sweep leaves nothing remaining");
        assert!(
            done.sweeps.iter().all(|s| s.phase == Phase::Finished && s.indexed == Some(7)),
            "every sweep must record its own real return value, got {:?}",
            done.sweeps
        );
    }

    /// The invariant that lets this module claim it reports the semaphore's
    /// state rather than approximating it.
    #[tokio::test]
    async fn no_more_sweeps_run_at_once_than_the_gate_allows() {
        for limit in [1usize, 2] {
            let registry = Arc::new(BackfillRegistry::new());
            registry.set_concurrency_limit(limit);
            let gate = Arc::new(Semaphore::new(limit));
            let names: &[&'static str] = &["a", "b", "c", "d", "e", "f"];
            let releases = spawn_parked_sweeps(&registry, &gate, names);

            wait_until("the gate to be saturated", || registry.status("n", Some(0)).running.len() == limit).await;

            // Sample repeatedly while sweeps hand permits to each other.
            for release in releases {
                let observed = registry.status("n", Some(0)).running.len();
                assert!(
                    observed <= limit,
                    "at concurrency {limit}, {observed} sweeps were reported running at once"
                );
                release.send(()).unwrap();
                tokio::time::sleep(Duration::from_millis(2)).await;
            }

            wait_until("every sweep to finish", || !registry.status("n", Some(0)).startup_work_in_progress).await;
        }
    }

    #[tokio::test]
    async fn a_gate_closed_before_admission_reports_abandoned_rather_than_finished() {
        let registry = Arc::new(BackfillRegistry::new());
        let gate = Arc::new(Semaphore::new(0));
        spawn_index_backfill(Arc::clone(&gate), Arc::clone(&registry), "never-runs", CostClass::Constant, |_| async {
            0
        });
        gate.close();

        wait_until("the abandoned sweep to be recorded", || {
            registry.status("n", Some(0)).sweeps.first().map(|s| s.phase) == Some(Phase::Abandoned)
        })
        .await;
        let status = registry.status("n", Some(0));
        assert!(!status.startup_work_in_progress, "an abandoned sweep is not still-in-progress work");
        assert!(
            status.sweeps.iter().all(|s| s.indexed.is_none()),
            "a sweep that never ran must not report an indexed count"
        );
    }

    /// The per-repository counter has to survive the `continue` paths every
    /// one of these six loops uses to skip a repository.
    #[test]
    fn a_repository_skipped_by_continue_still_counts_as_processed() {
        let progress = SweepProgress::detached("skipper", CostClass::PerRepositoryQuery);
        progress.set_repositories_total(5);
        for i in 0..5 {
            let _step = progress.repository_step();
            if i % 2 == 0 {
                continue; // exactly the shape of "no HEAD, nothing to index"
            }
        }
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.repositories_processed, 5, "skipped repositories are still processed repositories");
        assert_eq!(snapshot.repositories_remaining, Some(0));
    }

    /// The heart of the "remaining count" design: the plain sum and the
    /// dominant sum must disagree, on purpose, when the sweeps are uneven.
    #[test]
    fn the_dominant_sum_excludes_the_sweeps_that_clear_in_milliseconds() {
        let registry = BackfillRegistry::new();
        let dominant = registry.register("semantic-file", CostClass::PerFile);
        let cheap_a = registry.register("semantic-specification", CostClass::PerRepositoryQuery);
        let cheap_b = registry.register("semantic-architecture", CostClass::PerRepositoryQuery);
        let constant = registry.register("semantic-decision", CostClass::Constant);

        for sweep in [&dominant, &cheap_a, &cheap_b, &constant] {
            sweep.started();
        }
        for sweep in [&dominant, &cheap_a, &cheap_b] {
            sweep.set_repositories_total(513);
        }
        for _ in 0..33 {
            let _step = dominant.repository_step();
        }
        // The cheap sweeps are nearly done, as they are in practice.
        for _ in 0..508 {
            let _a = cheap_a.repository_step();
            let _b = cheap_b.repository_step();
        }

        let status = registry.status("node", Some(513));
        assert_eq!(
            status.repositories_remaining,
            Some(490),
            "the plain sum counts 480 real per-file repositories alongside 10 index lookups"
        );
        assert_eq!(
            status.repositories_remaining_dominant,
            Some(480),
            "the dominant sum reports only the per-file work that predicts time to idle"
        );
        assert_eq!(
            status.sweeps.iter().find(|s| s.name == "semantic-decision").and_then(|s| s.repositories_remaining),
            None,
            "a sweep that never iterates repositories has no repository total to report"
        );
    }

    /// A queued dominant sweep is the case a naive in-memory-only aggregate
    /// gets exactly backwards, reporting nothing left while the expensive
    /// sweep has not started.
    #[test]
    fn a_queued_sweep_is_estimated_from_the_repository_count_not_reported_as_zero() {
        let registry = BackfillRegistry::new();
        let queued = registry.register("semantic-file", CostClass::PerFile);
        assert_eq!(queued.snapshot().phase, Phase::Queued);

        let with_estimate = registry.status("node", Some(513));
        assert_eq!(
            with_estimate.repositories_remaining_dominant,
            Some(513),
            "a queued per-file sweep still has every repository ahead of it"
        );

        let without_estimate = registry.status("node", None);
        assert_eq!(
            without_estimate.repositories_remaining, None,
            "with no repository count available the sum must read unknown, not zero"
        );
        assert!(
            without_estimate.startup_work_in_progress,
            "an unknown remaining count must not make in-progress work look finished"
        );
    }

    /// A `PerFile`-class sweep that genuinely has nothing to walk (an
    /// empty database, or a `list_all_repository_ids` error the caller
    /// already logs and gives up on) still reports `repositories_total(0)`
    /// before finishing. The static class must not make that look like
    /// pending work.
    ///
    /// This used to document `code-search`'s own real O(1) bail-out on a
    /// warm index specifically (`if !file_content_index.is_empty() {
    /// return; }`) — task 5.3 (`backfill-resource-budget-at-scale`,
    /// `design.md` §6.7) replaced that whole-index check with a
    /// per-repository one, so `code-search` no longer takes this path on a
    /// warm index; it now walks every repository's own coverage like every
    /// other sweep. The zero-total case itself is still real and still
    /// needs this exact test — just no longer coupled to that one sweep's
    /// history.
    #[test]
    fn a_sweep_that_finishes_with_zero_repositories_total_contributes_nothing_despite_its_per_file_class() {
        let registry = BackfillRegistry::new();
        let code_search = registry.register("code-search", CostClass::PerFile);
        code_search.started();
        code_search.set_repositories_total(0); // e.g. an empty database, or a repository-listing error
        code_search.finished(0);

        let status = registry.status("node", Some(513));
        assert_eq!(status.repositories_remaining_dominant, Some(0));
        assert!(!status.startup_work_in_progress, "a finished sweep is not startup work in progress");
    }
}
