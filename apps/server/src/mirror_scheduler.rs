//! Pull-mirror scheduling (P3-7, `P3-T7`, `ARCHITECTURE.md` §4.7) —
//! periodically claims each `mirror_config` row's own lease
//! (`lease::mirror_job_kind`) and, if it wins, runs a real
//! `GitBackend::fetch_from_remote`. Same "process-lifetime background
//! task" shape `outbox::spawn_relay`/`gc::spawn_scheduler` already
//! established.
//!
//! **`try_acquire`, not `acquire_waiting`** — dedup, not mutual
//! exclusion: if another node already holds this mirror's lease this
//! tick, skip it rather than wait. `ARCHITECTURE.md` §4.7's own words:
//! "whichever replica's timer fires first claims the `JOB_LEASE` row ...
//! every other replica's timer sees a live lease and skips that tick."
//!
//! **A successful fetch that actually changed refs is published through
//! the exact same `outbox::record_push` a real push already uses** — so
//! a mirrored update is indistinguishable, downstream (indexer,
//! webhooks), from one that arrived via `git push`. This is the same
//! "any scenario that needs an event-driven side effect must go through
//! the real event path" lesson this project's own `demo/` scenarios
//! already learned twice for pushes; a mirror silently updating refs
//! with no outbox row would be that exact mistake, one layer up.
//!
//! **Pull work is durable and claimed in batches** from `mirror_sync_work`
//! with `FOR UPDATE SKIP LOCKED`. A bounded worker pool runs each fetch;
//! per-mirror leases remain as a second fence across scheduler replicas.
//! Periodic success schedules the next pull with jitter, and failures retain
//! the work with capped exponential backoff.
//!
//! **Push is durable too** (REQ-RMR-010): `push_mirror_indexer` only enqueues
//! coalesced push work on `RepositoryUpdated`, and this scheduler's own push
//! loop claims it with the same lease/backoff discipline as pull, so a failed
//! push survives restarts and retries instead of dying in the DLQ.
//!
//! Push remains event-driven through `push_mirror_indexer`; this scheduler
//! claims the durable work that consumer records.

use crate::availability::{AvailabilityMetrics, MirrorSyncDirection};
use crate::lease;
use crate::outbox;
use crate::mirror_concurrency::MirrorSyncLimiter;
use common::Result;
use git::{FetchReport, GitBackend};
use metadata::{MirrorConfig, MirrorDirection, MirrorRepository, MirrorSyncWork};
use secrets::SecretStore;
use sqlx::PgPool;
use std::sync::Arc;
use tokio::task::JoinSet;
use std::time::Duration;
use uuid::Uuid;

/// The long-lived handles one scheduler pass needs, so the pass itself stays
/// within the argument-count boundary its call site already controls.
pub struct MirrorSyncDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub mirrors: Arc<dyn MirrorRepository>,
    pub secret_store: Arc<dyn SecretStore>,
    pub limiter: Arc<MirrorSyncLimiter>,
    pub availability: Arc<AvailabilityMetrics>,
}

#[allow(clippy::too_many_arguments)] // one composition-root call site (main.rs); a params-struct would just move the same field count into a second type the caller still fills in by hand.
pub fn spawn_scheduler(
    pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    mirrors: Arc<dyn MirrorRepository>,
    secret_store: Arc<dyn SecretStore>,
    limiter: Arc<MirrorSyncLimiter>,
    availability: Arc<AvailabilityMetrics>,
    node_id: String,
    interval: Duration,
    failure_backoff_base: Duration,
    failure_backoff_max: Duration,
) -> tokio::task::JoinHandle<()> {
    let pull_workers = MirrorSyncDeps {
        git_backend: git_backend.clone(),
        mirrors: mirrors.clone(),
        secret_store: secret_store.clone(),
        limiter: limiter.clone(),
        availability: availability.clone(),
    };
    let push_workers = MirrorSyncDeps { git_backend, mirrors, secret_store, limiter, availability };
    let push_pool = pool.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PULL_QUEUE_POLL_INTERVAL).await;
            run_once_with_backoff(&pool, &pull_workers, &node_id, interval, failure_backoff_base, failure_backoff_max).await;
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PUSH_QUEUE_POLL_INTERVAL).await;
            run_push_once(&push_pool, &push_workers, failure_backoff_base, failure_backoff_max).await;
        }
    })
}

/// NF-33: the real fetch-then-publish-then-record body, extracted so
/// `POST /repos/import` can run a mirror's *first* sync immediately,
/// synchronously, inline with the request that creates it — an import
/// must feel synchronous ("I imported this repo" means the content is
/// there when the request returns), not wait up to this scheduler's own
/// `interval` for the periodic sweep to get to it. Same real
/// fetch/publish/record sequence `run_once` always ran inline before
/// this extraction; behavior is unchanged, only reused now. Secondary
/// bookkeeping failures (the outbox write, `record_sync_result` itself)
/// are logged, not propagated — a real git fetch that actually
/// succeeded must not be reported as a failure just because its own
/// audit trail had trouble, the same "log, don't fail the real outcome"
/// call `run_once` already made before this split.
pub async fn sync_one(
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    mirrors: &dyn MirrorRepository,
    secret_store: &dyn SecretStore,
    mirror: &MirrorConfig,
) -> Result<FetchReport> {
    let attempt_id = match crate::mirror_sync_history::start(pool, mirror.id, MirrorDirection::Pull.as_str()).await {
        Ok(id) => id,
        Err(error) => {
            tracing::error!(error = %error, mirror_id = %mirror.id, "mirror sync: failed to create attempt history row");
            Uuid::new_v4()
        }
    };
    let creds = match crate::mirror_credentials::resolve_for_scheduler(pool, secret_store, mirror.repo_id, mirror.credentials_secret_id).await {
        Ok(credentials) => credentials,
        Err(error) => {
            tracing::error!(error = %error, mirror_id = %mirror.id, "mirror sync: configured credentials are unavailable");
            if let Err(record_error) = mirrors.record_sync_result(mirror.id, MirrorDirection::Pull, &format!("error: {error}"), chrono::Utc::now()).await {
                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror sync: failed to record unavailable credential status");
            }
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &[], Some("configured credentials are unavailable")).await;
            return Err(error);
        }
    };
    let fetch = if mirror.direction == MirrorDirection::Both {
        git_backend.fetch_from_remote_non_force(mirror.repo_id, &mirror.id.to_string(), &mirror.remote_url, creds).await
    } else {
        git_backend.fetch_from_remote(mirror.repo_id, &mirror.remote_url, creds).await
    };
    match fetch {
        Ok(report) => {
            if !report.updated_refs.is_empty() {
                let updates: Vec<(String, String, String)> = report
                    .updated_refs
                    .iter()
                    .map(|u| (u.old.as_str().to_string(), u.new.as_str().to_string(), u.name.clone()))
                    .collect();
                let event_result = if mirror.direction == MirrorDirection::Both {
                    outbox::record_mirror_push(pool, mirror.repo_id.as_uuid(), &updates, mirror.id, attempt_id).await
                } else {
                    outbox::record_push(pool, mirror.repo_id.as_uuid(), &updates).await
                };
                if let Err(e) = event_result {
                    tracing::error!(error = %e, mirror_id = %mirror.id, "mirror sync: failed to record outbox rows for a mirrored update");
                }
            }
            let updated: Vec<_> = report.updated_refs.iter().map(|reference| reference.name.clone()).collect();
            // REQ-RMR-009: a fetch that brought nothing is "nothing to transfer",
            // never a success badge that hides an idle mirror.
            let status = if !report.diverged_refs.is_empty() {
                "partial"
            } else if report.updated_refs.is_empty() {
                "nothing"
            } else {
                "success"
            };
            let summary = if report.diverged_refs.is_empty() {
                status.to_string()
            } else {
                format!("partial; diverged refs: {}", report.diverged_refs.join(", "))
            };
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, status, &updated, &report.diverged_refs, None).await;
            tracing::info!(mirror_id = %mirror.id, repo_id = %mirror.repo_id, updated = report.updated_refs.len(), diverged = report.diverged_refs.len(), "mirror sync: synced");
            if let Err(e) = mirrors.record_sync_result(mirror.id, MirrorDirection::Pull, &summary, chrono::Utc::now()).await {
                tracing::error!(error = %e, mirror_id = %mirror.id, "mirror sync: failed to record sync result");
            }
            Ok(report)
        }
        Err(e) => {
            tracing::error!(error = %e, mirror_id = %mirror.id, "mirror sync: fetch_from_remote failed");
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &[], Some(&e.to_string())).await;
            if let Err(record_err) = mirrors.record_sync_result(mirror.id, MirrorDirection::Pull, &format!("error: {e}"), chrono::Utc::now()).await {
                tracing::error!(error = %record_err, mirror_id = %mirror.id, "mirror sync: failed to record sync result");
            }
            Err(e)
        }
    }
}

/// One pass over the durable push queue: claim due work, push it, and either
/// clear the work (nothing newer arrived) or retain it with capped backoff.
pub async fn run_push_once(pool: &PgPool, workers: &MirrorSyncDeps, failure_backoff_base: Duration, failure_backoff_max: Duration) {
    let now = chrono::Utc::now();
    let lease_until = due_at_after(now, PUSH_WORK_LEASE);
    let work = match workers.mirrors.claim_due_push_work(now, lease_until, PUSH_WORKER_COUNT as i64).await {
        Ok(work) => work,
        Err(error) => {
            tracing::error!(error = %error, "mirror push scheduler: failed to claim durable push work");
            return;
        }
    };
    let mut workers_set = JoinSet::new();
    for item in work {
        let pool = pool.clone();
        let git_backend = workers.git_backend.clone();
        let mirrors = workers.mirrors.clone();
        let secret_store = workers.secret_store.clone();
        let limiter = workers.limiter.clone();
        let availability = workers.availability.clone();
        workers_set.spawn(async move {
            push_one(&pool, git_backend.as_ref(), mirrors.as_ref(), secret_store.as_ref(), limiter.as_ref(), availability.as_ref(), item, failure_backoff_base, failure_backoff_max).await;
        });
    }
    while let Some(result) = workers_set.join_next().await {
        if let Err(error) = result {
            tracing::error!(error = %error, "mirror push scheduler: worker task failed");
        }
    }
}

#[allow(clippy::too_many_arguments)] // one worker's own composition; MirrorSyncDeps already groups the long-lived handles.
async fn push_one(
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    mirrors: &dyn MirrorRepository,
    secret_store: &dyn SecretStore,
    limiter: &MirrorSyncLimiter,
    availability: &AvailabilityMetrics,
    work: MirrorSyncWork,
    failure_backoff_base: Duration,
    failure_backoff_max: Duration,
) {
    let mirror = &work.mirror;
    let attempt_id = match crate::mirror_sync_history::start(pool, mirror.id, MirrorDirection::Push.as_str()).await {
        Ok(id) => id,
        Err(error) => {
            tracing::error!(error = %error, mirror_id = %mirror.id, "mirror push scheduler: failed to create attempt history row");
            Uuid::new_v4()
        }
    };
    let retry_at = || due_at_after(chrono::Utc::now(), jittered_backoff_delay(retry_delay(work.attempts, failure_backoff_base, failure_backoff_max), failure_backoff_max));
    let creds = match crate::mirror_credentials::resolve_for_repo(pool, secret_store, mirror.repo_id, mirror.credentials_secret_id).await {
        Ok(credentials) => credentials,
        Err(error) => {
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &[], Some("configured credentials are unavailable")).await;
            if let Err(record_error) = mirrors.record_sync_result(mirror.id, MirrorDirection::Push, &format!("error: {error}"), chrono::Utc::now()).await {
                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror push scheduler: failed to record unavailable credential status");
            }
            if let Err(record_error) = mirrors.fail_push_work(mirror.id, work.generation, retry_at(), &error.to_string()).await {
                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror push scheduler: failed to retain unavailable credential work");
            }
            return;
        }
    };
    let sync_lease = match limiter.acquire_wait(mirror.id, &mirror.remote_url, mirror.credentials_secret_id).await {
        Ok(lease) => lease,
        Err(error) => {
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &[], Some("concurrency lease unavailable")).await;
            if let Err(record_error) = mirrors.fail_push_work(mirror.id, work.generation, retry_at(), &error.to_string()).await {
                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror push scheduler: failed to retain work after concurrency lease error");
            }
            return;
        }
    };
    let started = std::time::Instant::now();
    let push_result = sync_lease
        .run(git_backend.push_to_remote(mirror.repo_id, &mirror.remote_url, creds, &crate::push_mirror_indexer::full_mirror_refspecs()))
        .await;
    availability.observe_mirror_sync_duration(MirrorSyncDirection::Push, started.elapsed());
    if let Err(error) = sync_lease.release().await {
        tracing::warn!(error = %error, mirror_id = %mirror.id, "mirror push scheduler: failed to release concurrency slots");
    }
    match push_result {
        Ok(report) => {
            let refs: Vec<_> = report.updated_refs.iter().map(|reference| reference.name.clone()).collect();
            let status = if refs.is_empty() { "nothing" } else { "success" };
            tracing::info!(mirror_id = %mirror.id, repo_id = %mirror.repo_id, updated = report.updated_refs.len(), "mirror push scheduler: pushed");
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, status, &refs, &[], None).await;
            if let Err(error) = mirrors.record_sync_result(mirror.id, MirrorDirection::Push, status, chrono::Utc::now()).await {
                tracing::error!(error = %error, mirror_id = %mirror.id, "mirror push scheduler: failed to record sync result");
            }
            if let Err(error) = mirrors.complete_push_work(mirror.id, work.generation).await {
                tracing::error!(error = %error, mirror_id = %mirror.id, "mirror push scheduler: failed to complete push work");
            }
        }
        Err(error) => {
            let error_text = error.to_string();
            let rejected: Vec<_> = error_text.lines().filter(|line| line.trim_start().starts_with('!')).map(str::trim).map(str::to_owned).collect();
            let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &rejected, Some(&error_text)).await;
            if let Err(record_error) = mirrors.record_sync_result(mirror.id, MirrorDirection::Push, &format!("error: {error}"), chrono::Utc::now()).await {
                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror push scheduler: failed to record sync result");
            }
            if let Err(record_error) = mirrors.fail_push_work(mirror.id, work.generation, retry_at(), &error_text).await {
                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror push scheduler: failed to retain failed push work");
            }
        }
    }
}

fn retry_delay(consecutive_failures: i32, base: Duration, max: Duration) -> Duration {
    if consecutive_failures <= 0 || base.is_zero() || max.is_zero() {
        return Duration::ZERO;
    }
    let exponent = (consecutive_failures - 1).min(31) as u32;
    let multiplier = 1u32.checked_shl(exponent).unwrap_or(u32::MAX);
    base.checked_mul(multiplier).unwrap_or(max).min(max)
}

const PULL_WORKER_COUNT: usize = 16;
const PULL_WORK_LEASE: Duration = Duration::from_secs(300);
const PULL_QUEUE_POLL_INTERVAL: Duration = Duration::from_secs(5);
const PUSH_WORKER_COUNT: usize = 16;
const PUSH_WORK_LEASE: Duration = Duration::from_secs(300);
const PUSH_QUEUE_POLL_INTERVAL: Duration = Duration::from_secs(5);

fn jittered_delay(delay: Duration) -> Duration {
    let base_ms = delay.as_millis().min(u64::MAX as u128) as u64;
    let jitter_ms = base_ms / 5;
    let jitter = if jitter_ms == 0 { 0 } else { Uuid::new_v4().as_u128() as u64 % (jitter_ms + 1) };
    delay.saturating_add(Duration::from_millis(jitter))
}

fn jittered_backoff_delay(delay: Duration, max: Duration) -> Duration {
    jittered_delay(delay).min(max)
}

fn due_at_after(now: chrono::DateTime<chrono::Utc>, delay: Duration) -> chrono::DateTime<chrono::Utc> {
    now + chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::MAX)
}

pub async fn run_once_with_backoff(
    pool: &PgPool,
    workers: &MirrorSyncDeps,
    node_id: &str,
    interval: Duration,
    failure_backoff_base: Duration,
    failure_backoff_max: Duration,
) {
    if let Err(error) = crate::mirror_sync_history::prune(pool).await {
        tracing::warn!(error = %error, "mirror scheduler: failed to prune expired sync history");
    }

    let now = chrono::Utc::now();
    let lease_until = due_at_after(now, PULL_WORK_LEASE);
    let work = match workers.mirrors.claim_due_pull_work(now, lease_until, PULL_WORKER_COUNT as i64).await {
        Ok(work) => work,
        Err(error) => {
            tracing::error!(error = %error, "mirror scheduler: failed to claim durable pull work");
            return;
        }
    };

    let mut workers_set = JoinSet::new();
    for item in work {
        let pool = pool.clone();
        let git_backend = workers.git_backend.clone();
        let mirrors = workers.mirrors.clone();
        let secret_store = workers.secret_store.clone();
        let limiter = workers.limiter.clone();
        let availability = workers.availability.clone();
        let node_id = node_id.to_owned();
        workers_set.spawn(async move {
            let mirror = item.mirror;
            let job_kind = lease::mirror_job_kind(mirror.id);
            match lease::try_acquire(&pool, mirror.repo_id.as_uuid(), &job_kind, &node_id).await {
                Ok(Some(handle)) => {
                    match limiter.acquire(mirror.id, &mirror.remote_url, mirror.credentials_secret_id).await {
                        Ok(Some(sync_lease)) => {
                            let started = std::time::Instant::now();
                            let result = sync_lease
                                .run(sync_one(&pool, git_backend.as_ref(), mirrors.as_ref(), secret_store.as_ref(), &mirror))
                                .await;
                            availability.observe_mirror_sync_duration(MirrorSyncDirection::Pull, started.elapsed());
                            if let Err(error) = sync_lease.release().await {
                                tracing::warn!(error = %error, mirror_id = %mirror.id, "mirror scheduler: failed to release concurrency slots");
                            }
                            match result {
                        Ok(_) => {
                            let next = due_at_after(chrono::Utc::now(), jittered_delay(interval));
                            if let Err(error) = mirrors.complete_pull_work(mirror.id, next).await {
                                tracing::error!(error = %error, mirror_id = %mirror.id, "mirror scheduler: failed to complete durable pull work");
                            }
                        }
                        Err(error) => {
                            let backoff = retry_delay(item.attempts, failure_backoff_base, failure_backoff_max);
                            let retry_at = due_at_after(chrono::Utc::now(), jittered_backoff_delay(backoff, failure_backoff_max));
                            if let Err(record_error) = mirrors.fail_pull_work(mirror.id, retry_at, &error.to_string()).await {
                                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror scheduler: failed to retain pull retry");
                            }
                        }
                            }
                        }
                        Ok(None) => {
                            let next = due_at_after(chrono::Utc::now(), Duration::from_secs(5));
                            if let Err(error) = mirrors.complete_pull_work(mirror.id, next).await {
                                tracing::error!(error = %error, mirror_id = %mirror.id, "mirror scheduler: failed to defer work after concurrency limit");
                            }
                        }
                        Err(error) => {
                            let retry_at = due_at_after(chrono::Utc::now(), Duration::from_secs(5));
                            if let Err(record_error) = mirrors.fail_pull_work(mirror.id, retry_at, &format!("concurrency lease unavailable: {error}")).await {
                                tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror scheduler: failed to requeue work after concurrency lease error");
                            }
                        }
                    }
                    if let Err(error) = lease::release(&pool, &handle).await {
                        tracing::error!(error = %error, mirror_id = %mirror.id, "mirror scheduler: failed to release the mirror lease");
                    }
                }
                Ok(None) => {
                    let retry_at = due_at_after(chrono::Utc::now(), Duration::from_secs(5));
                    if let Err(error) = mirrors.complete_pull_work(mirror.id, retry_at).await {
                        tracing::error!(error = %error, mirror_id = %mirror.id, "mirror scheduler: failed to defer work after mirror lease contention");
                    }
                }
                Err(error) => {
                    let backoff = retry_delay(item.attempts, failure_backoff_base, failure_backoff_max);
                    let retry_at = due_at_after(chrono::Utc::now(), jittered_backoff_delay(backoff, failure_backoff_max));
                    if let Err(record_error) = mirrors.fail_pull_work(mirror.id, retry_at, &error.to_string()).await {
                        tracing::error!(error = %record_error, mirror_id = %mirror.id, "mirror scheduler: failed to retain work after lease error");
                    }
                }
            }
        });
    }
    while let Some(result) = workers_set.join_next().await {
        if let Err(error) = result {
            tracing::error!(error = %error, "mirror scheduler: worker task failed");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::{jittered_backoff_delay, retry_delay};
    use std::time::Duration;

    #[test]
    fn failure_backoff_doubles_and_is_capped() {
        let base = Duration::from_secs(10);
        let max = Duration::from_secs(35);
        assert_eq!(retry_delay(0, base, max), Duration::ZERO);
        assert_eq!(retry_delay(1, base, max), Duration::from_secs(10));
        assert_eq!(retry_delay(2, base, max), Duration::from_secs(20));
        assert_eq!(retry_delay(3, base, max), Duration::from_secs(35));
        assert_eq!(retry_delay(31, base, max), Duration::from_secs(35));
    }

    #[test]
    fn retry_jitter_does_not_exceed_the_configured_maximum() {
        let max = Duration::from_millis(10);
        for _ in 0..64 {
            assert_eq!(jittered_backoff_delay(Duration::from_secs(30), max), max);
        }
    }

    #[test]
    fn zero_backoff_keeps_manual_sweeps_immediate() {
        assert_eq!(retry_delay(4, Duration::ZERO, Duration::from_secs(10)), Duration::ZERO);
        assert_eq!(retry_delay(4, Duration::from_secs(10), Duration::ZERO), Duration::ZERO);
    }
}
