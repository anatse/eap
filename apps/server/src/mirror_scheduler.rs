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
use git::{GitBackend, RemoteCredentials};
use metadata::{MirrorDirection, MirrorRepository};
use secrets::SecretStore;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

pub fn spawn_scheduler(
    pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    mirrors: Arc<dyn MirrorRepository>,
    secret_store: Arc<dyn SecretStore>,
    node_id: String,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            run_once(&pool, git_backend.as_ref(), mirrors.as_ref(), secret_store.as_ref(), &node_id).await;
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

pub async fn run_once(pool: &PgPool, git_backend: &dyn GitBackend, mirrors: &dyn MirrorRepository, secret_store: &dyn SecretStore, node_id: &str) {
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

        let job_kind = lease::mirror_job_kind(mirror.id);
        match lease::try_acquire(pool, mirror.repo_id.as_uuid(), &job_kind, node_id).await {
            Ok(Some(handle)) => {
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
                                tracing::error!(error = %e, mirror_id = %mirror.id, "mirror scheduler: failed to record outbox rows for a mirrored update");
                            }
                        }
                        tracing::info!(mirror_id = %mirror.id, repo_id = %mirror.repo_id, updated = report.updated_refs.len(), "mirror scheduler: synced");
                        if let Err(e) = mirrors.record_sync_result(mirror.id, "success", chrono::Utc::now()).await {
                            tracing::error!(error = %e, mirror_id = %mirror.id, "mirror scheduler: failed to record sync result");
                        }
                    }
                    Err(e) => {
                        tracing::error!(error = %e, mirror_id = %mirror.id, "mirror scheduler: fetch_from_remote failed");
                        if let Err(record_err) = mirrors.record_sync_result(mirror.id, &format!("error: {e}"), chrono::Utc::now()).await {
                            tracing::error!(error = %record_err, mirror_id = %mirror.id, "mirror scheduler: failed to record sync result");
                        }
                    }
                }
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
