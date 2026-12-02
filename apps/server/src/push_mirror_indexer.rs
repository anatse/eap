//! Push-mirror consumer (Phase 5, P5-3; `ARCHITECTURE.md` §4.7's own
//! sequence-diagram note: "push-mirrors instead react to
//! `RepositoryUpdated` directly and call `push_to_remote` near-real-time,
//! no polling needed"). `mirror_scheduler.rs`'s own module doc named this
//! as real future scope ever since P3-T7 ("push is real future scope: a
//! push-mirror is meant to react to `RepositoryUpdated` directly ... not
//! something this periodic scheduler should ever drive") — this is that
//! scope, closed for real, needed by this phase's own P5-3 (a repository's
//! git objects kept current on a region-B platform instance via the
//! existing mirror machinery, resolving the one gap `ARCHITECTURE.md`
//! §4.7's own geo-replication sketch left unaddressed: where Region B's
//! `RepositoryStorage` data comes from).
//!
//! **Shared `group.id`, not per-node** — same reasoning `semantic_indexer.rs`
//! already gives for the identical shape: `mirror_config`/its
//! pull-and-push status bookkeeping is real, durable Postgres, not an
//! in-memory per-node structure, so a `RepositoryUpdated` only needs to
//! trigger one real push per mirror, not N (one per node). A shared
//! group means Kafka delivers each event to exactly one node in the
//! group, avoiding N nodes redundantly racing to push the same refs to
//! the same remote (harmless since `git push` is naturally idempotent,
//! but wasted work and log noise for nothing).
//!
//! **`auto.offset.reset = "latest"`, matching every other per-repository-
//! event consumer in this codebase** (`search_indexer`/`semantic_indexer`/
//! `commit_indexer`) — a push-mirror only needs to react to activity from
//! here forward, not replay this broker's entire historical backlog.

use crate::availability::{AvailabilityMetrics, MirrorSyncDirection};
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::mirror_concurrency::MirrorSyncLimiter;
use crate::events::{self, RepositoryUpdated};
use common::RepoId;
use git::{GitBackend, RefSpec};
use metadata::{MirrorDirection, MirrorRepository};
use rdkafka::consumer::{Consumer, StreamConsumer};
use secrets::SecretStore;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const PUSH_MIRROR_DLQ_TOPIC: &str = "push-mirror-indexer.dlq";
fn should_skip_echo(mirror_id: Uuid, origin_mirror_id: Option<Uuid>) -> bool {
    origin_mirror_id == Some(mirror_id)
}
/// The real production group id (`main()`'s own call). Real bug found by
/// hand this session: `group_id` used to be baked in as this literal
/// directly inside `spawn_consumer`, so every test call site shared it
/// with every *other* test call site **and with a real, separately
/// running `apps/server` process on the same broker** — the exact class
/// of bug `verify_trigger::spawn_consumer`'s own doc already tells the
/// story of and was built parameterized from day one to avoid. Confirmed
/// live: `push_mirror_config_drives_a_real_push_to_the_remote_on_a_real_repository_update`
/// failed consistently, even in isolation, only while a real dogfood
/// `apps/server` was also running against the same Kafka broker — its
/// own push-mirror-indexer consumer was winning the single-partition
/// `repository-updated` topic's assignment in every rebalance, starving
/// the test's own consumer of the one event it was waiting for. Stopping
/// that process made the test pass immediately, confirming the cause
/// before writing this fix.
pub const PRODUCTION_GROUP_ID: &str = "push-mirror-indexer";

/// Every branch and tag, mirroring `fetch_from_remote`'s own hardcoded
/// refspec pair (P3-7) — a push-mirror's job is "keep the far side
/// current with everything," the same scope a pull-mirror already
/// assumes in the other direction, not a partial/selective sync.
fn full_mirror_refspecs() -> Vec<RefSpec> {
    vec![RefSpec("refs/heads/*:refs/heads/*".to_string()), RefSpec("refs/tags/*:refs/tags/*".to_string())]
}

/// The long-lived handles every pushed event's sync needs; grouped so the
/// consumer entry point stays small and its caller stays readable.
#[derive(Clone)]
pub struct PushMirrorDeps {
    pub git_backend: Arc<dyn GitBackend>,
    pub mirrors: Arc<dyn MirrorRepository>,
    pub secret_store: Arc<dyn SecretStore>,
    pub limiter: Arc<MirrorSyncLimiter>,
    pub availability: Arc<AvailabilityMetrics>,
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
#[allow(clippy::too_many_arguments)] // Composition-root worker inputs are kept explicit at the existing call site.
pub fn spawn_consumer(
    brokers: &str,
    group_id: &str,
    pool: PgPool,
    deps: PushMirrorDeps,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the push-mirror-indexer consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, PUSH_MIRROR_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let deps = deps.clone();
            let pool = pool.clone();
            async move {
                push_mirrors_for_event(
                    &pool,
                    deps.git_backend.as_ref(),
                    deps.mirrors.as_ref(),
                    deps.secret_store.as_ref(),
                    deps.limiter.as_ref(),
                    deps.availability.as_ref(),
                    &payload,
                )
                .await
            }
        })
        .await;
    })
}

pub(crate) async fn push_mirrors_for_event(
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    mirrors: &dyn MirrorRepository,
    secret_store: &dyn SecretStore,
    limiter: &MirrorSyncLimiter,
    availability: &AvailabilityMetrics,
    payload: &[u8],
) -> HandlerOutcome {
    let value: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(value) => value,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    let origin_mirror_id = value.get("origin_mirror_id").and_then(serde_json::Value::as_str).and_then(|id| Uuid::parse_str(id).ok());
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };
    let repo_id = RepoId::new(repo_uuid);

    let configs = match mirrors.list_mirrors_for_repo(repo_id).await {
        Ok(c) => c,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list mirror configs for repo {repo_id}: {e}")),
    };
    let push_mirrors: Vec<_> = configs.into_iter().filter(|m| matches!(m.direction, MirrorDirection::Push | MirrorDirection::Both)).collect();
    if push_mirrors.is_empty() {
        return HandlerOutcome::Handled;
    }

    let refspecs = full_mirror_refspecs();
    for mirror in push_mirrors {
        if should_skip_echo(mirror.id, origin_mirror_id) {
            tracing::debug!(mirror_id = %mirror.id, repo_id = %repo_id, "push-mirror indexer: skipped update originating from this mirror");
            continue;
        }
        let attempt_id = match crate::mirror_sync_history::start(pool, mirror.id, MirrorDirection::Push.as_str()).await {
            Ok(id) => id,
            Err(error) => {
                tracing::error!(error = %error, mirror_id = %mirror.id, "push-mirror indexer: failed to create attempt history row");
                Uuid::new_v4()
            }
        };
        let creds = match crate::mirror_credentials::resolve_for_repo(pool, secret_store, repo_id, mirror.credentials_secret_id).await {
            Ok(credentials) => credentials,
            Err(error) => {
                let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &[], Some("configured credentials are unavailable")).await;
                if let Err(record_error) = mirrors.record_sync_result(mirror.id, MirrorDirection::Push, &format!("error: {error}"), chrono::Utc::now()).await {
                    tracing::error!(error = %record_error, mirror_id = %mirror.id, "push-mirror indexer: failed to record unavailable credential status");
                }
                return HandlerOutcome::Retry(format!("configured credentials unavailable for mirror {}: {error}", mirror.id));
            }
        };
        let sync_lease = match limiter.acquire_wait(mirror.id, &mirror.remote_url, mirror.credentials_secret_id).await {
            Ok(lease) => lease,
            Err(error) => return HandlerOutcome::Retry(format!("failed to acquire mirror concurrency slots: {error}")),
        };
        let started = std::time::Instant::now();
        let push_result = sync_lease.run(git_backend.push_to_remote(repo_id, &mirror.remote_url, creds, &refspecs)).await;
        availability.observe_mirror_sync_duration(MirrorSyncDirection::Push, started.elapsed());
        if let Err(error) = sync_lease.release().await {
            tracing::warn!(error = %error, mirror_id = %mirror.id, "push-mirror indexer: failed to release concurrency slots");
        }
        match push_result {
            Ok(report) => {
                tracing::info!(mirror_id = %mirror.id, repo_id = %repo_id, updated = report.updated_refs.len(), "push-mirror indexer: pushed");
                let refs: Vec<_> = report.updated_refs.iter().map(|reference| reference.name.clone()).collect();
                // Nothing new to send is its own state, not a fresh success.
                let status = if refs.is_empty() { "nothing" } else { "success" };
                let _ = crate::mirror_sync_history::finish(pool, attempt_id, status, &refs, &[], None).await;
                if let Err(e) = mirrors.record_sync_result(mirror.id, MirrorDirection::Push, status, chrono::Utc::now()).await {
                    tracing::error!(error = %e, mirror_id = %mirror.id, "push-mirror indexer: failed to record sync result");
                }
            }
            Err(e) => {
                let error_text = e.to_string();
                let rejected: Vec<_> = error_text.lines().filter(|line| line.trim_start().starts_with('!')).map(str::trim).map(str::to_owned).collect();
                let _ = crate::mirror_sync_history::finish(pool, attempt_id, "error", &[], &rejected, Some(&error_text)).await;
                if let Err(record_err) = mirrors.record_sync_result(mirror.id, MirrorDirection::Push, &format!("error: {e}"), chrono::Utc::now()).await {
                    tracing::error!(error = %record_err, mirror_id = %mirror.id, "push-mirror indexer: failed to record sync result");
                }
                return HandlerOutcome::Retry(format!("push_to_remote failed for mirror {} (repo {repo_id}): {e}", mirror.id));
            }
        }
    }

    HandlerOutcome::Handled
}

#[cfg(test)]
mod tests {
    use super::{full_mirror_refspecs, should_skip_echo};
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn mirror_origin_correlation_skips_only_the_source_mirror() {
        let source = Uuid::new_v4();
        let other = Uuid::new_v4();
        let event = json!({"repo":"repo", "ref":"refs/heads/main", "old":"0", "new":"1", "origin_mirror_id":source});
        let origin = event
            .get("origin_mirror_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
            .expect("test event has valid mirror provenance");
        assert!(should_skip_echo(source, Some(origin)));
        assert!(!should_skip_echo(other, Some(origin)));
        assert!(!should_skip_echo(source, None));
    }

    #[test]
    fn default_push_mirror_refspecs_never_force_remote_refs() {
        let refspecs = full_mirror_refspecs();
        assert_eq!(refspecs.len(), 2);
        assert!(refspecs.iter().all(|refspec| !refspec.0.starts_with('+')));
    }
}
