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
//! **Scheduling is real but intentionally simple for this phase**: one
//! flat periodic sweep of every `mirror_config` row
//! (`MirrorRepository::list_all_mirrors`), not `tokio-cron-scheduler`'s
//! per-job cron expressions `ARCHITECTURE.md` §4.7's own sketch names —
//! same scope limit `apps/server::gc`'s own module doc already took for
//! repository maintenance, recorded rather than assumed away (see
//! `tasks/phase-3-context.md`'s P3-7 entry).
//!
//! **Only `pull` mirrors run here.** `push` is real future scope: a
//! push-mirror is meant to react to `RepositoryUpdated` directly
//! (§4.7 — a different trigger shape, not a polling sweep), not
//! something this periodic scheduler should ever drive.

use crate::lease;
use crate::outbox;
use common::Result;
use git::{FetchReport, GitBackend, RemoteCredentials};
use metadata::{MirrorConfig, MirrorDirection, MirrorRepository};
use secrets::SecretStore;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

#[allow(clippy::too_many_arguments)] // one composition-root call site (main.rs); a params-struct would just move the same field count into a second type the caller still fills in by hand.
pub fn spawn_scheduler(
    pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    mirrors: Arc<dyn MirrorRepository>,
    secret_store: Arc<dyn SecretStore>,
    node_id: String,
    interval: Duration,
    failure_backoff_base: Duration,
    failure_backoff_max: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            run_once_with_backoff(
                &pool,
                git_backend.as_ref(),
                mirrors.as_ref(),
                secret_store.as_ref(),
                &node_id,
                failure_backoff_base,
                failure_backoff_max,
            )
            .await;
        }
    })
}

async fn resolve_credentials(secret_store: &dyn SecretStore, secret_id: Option<common::SecretId>) -> RemoteCredentials {
    let Some(secret_id) = secret_id else {
        return RemoteCredentials::default();
    };
    match secret_store.resolve(secret_id).await {
        Ok(value) => {
            let text = String::from_utf8_lossy(value.as_bytes()).to_string();
            match text.split_once(':') {
                Some((user, pass)) => RemoteCredentials { username: Some(user.to_string()), password_or_token: Some(pass.to_string()) },
                // No ':' -- treat the whole secret as a bearer token, "git" as a free-text
                // username (the same convention PAT-over-HTTPS Basic-auth already uses).
                None => RemoteCredentials { username: Some("git".to_string()), password_or_token: Some(text) },
            }
        }
        Err(e) => {
            tracing::error!(error = %e, "mirror scheduler: failed to resolve remote credentials, falling back to anonymous");
            RemoteCredentials::default()
        }
    }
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
    let creds = resolve_credentials(secret_store, mirror.credentials_secret_id).await;
    match git_backend.fetch_from_remote(mirror.repo_id, &mirror.remote_url, creds).await {
        Ok(report) => {
            if !report.updated_refs.is_empty() {
                let updates: Vec<(String, String, String)> = report
                    .updated_refs
                    .iter()
                    .map(|u| (u.old.as_str().to_string(), u.new.as_str().to_string(), u.name.clone()))
                    .collect();
                if let Err(e) = outbox::record_push(pool, mirror.repo_id.as_uuid(), &updates).await {
                    tracing::error!(error = %e, mirror_id = %mirror.id, "mirror sync: failed to record outbox rows for a mirrored update");
                }
            }
            tracing::info!(mirror_id = %mirror.id, repo_id = %mirror.repo_id, updated = report.updated_refs.len(), "mirror sync: synced");
            if let Err(e) = mirrors.record_sync_result(mirror.id, "success", chrono::Utc::now()).await {
                tracing::error!(error = %e, mirror_id = %mirror.id, "mirror sync: failed to record sync result");
            }
            Ok(report)
        }
        Err(e) => {
            tracing::error!(error = %e, mirror_id = %mirror.id, "mirror sync: fetch_from_remote failed");
            if let Err(record_err) = mirrors.record_sync_result(mirror.id, &format!("error: {e}"), chrono::Utc::now()).await {
                tracing::error!(error = %record_err, mirror_id = %mirror.id, "mirror sync: failed to record sync result");
            }
            Err(e)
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

fn is_in_backoff(mirror: &MirrorConfig, now: chrono::DateTime<chrono::Utc>, base: Duration, max: Duration) -> bool {
    let Some(last_attempt) = mirror.last_synced_at else {
        return false;
    };
    let delay = retry_delay(mirror.consecutive_failures, base, max);
    delay > Duration::ZERO && now < last_attempt + chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::MAX)
}

pub async fn run_once_with_backoff(
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    mirrors: &dyn MirrorRepository,
    secret_store: &dyn SecretStore,
    node_id: &str,
    failure_backoff_base: Duration,
    failure_backoff_max: Duration,
) {
    let configs = match mirrors.list_all_mirrors().await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "mirror scheduler: failed to list mirror configs, skipping this sweep");
            return;
        }
    };

    for mirror in configs {
        if mirror.direction != MirrorDirection::Pull {
            continue; // push-mirrors react to RepositoryUpdated directly, not this sweep
        }

        if is_in_backoff(&mirror, chrono::Utc::now(), failure_backoff_base, failure_backoff_max) {
            tracing::debug!(mirror_id = %mirror.id, consecutive_failures = mirror.consecutive_failures, "mirror scheduler: retry is in backoff");
            continue;
        }

        let job_kind = lease::mirror_job_kind(mirror.id);
        match lease::try_acquire(pool, mirror.repo_id.as_uuid(), &job_kind, node_id).await {
            Ok(Some(handle)) => {
                let _ = sync_one(pool, git_backend, mirrors, secret_store, &mirror).await;
                if let Err(e) = lease::release(pool, &handle).await {
                    tracing::error!(error = %e, mirror_id = %mirror.id, "mirror scheduler: failed to release the mirror lease");
                }
            }
            Ok(None) => {
                // Another node already holds this mirror's lease this
                // tick -- dedup, not a problem, so no log noise.
            }
            Err(e) => {
                tracing::error!(error = %e, mirror_id = %mirror.id, "mirror scheduler: failed to claim the mirror lease");
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::retry_delay;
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
    fn zero_backoff_keeps_manual_sweeps_immediate() {
        assert_eq!(retry_delay(4, Duration::ZERO, Duration::from_secs(10)), Duration::ZERO);
        assert_eq!(retry_delay(4, Duration::from_secs(10), Duration::ZERO), Duration::ZERO);
    }
}
