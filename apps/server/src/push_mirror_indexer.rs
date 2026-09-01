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
//! `last_sync_status` bookkeeping is real, durable Postgres, not an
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

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use common::RepoId;
use git::{GitBackend, RefSpec, RemoteCredentials};
use metadata::{MirrorDirection, MirrorRepository};
use rdkafka::consumer::{Consumer, StreamConsumer};
use secrets::SecretStore;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const PUSH_MIRROR_DLQ_TOPIC: &str = "push-mirror-indexer.dlq";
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
    vec![RefSpec("+refs/heads/*:refs/heads/*".to_string()), RefSpec("+refs/tags/*:refs/tags/*".to_string())]
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    group_id: &str,
    git_backend: Arc<dyn GitBackend>,
    mirrors: Arc<dyn MirrorRepository>,
    secret_store: Arc<dyn SecretStore>,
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
            let git_backend = git_backend.clone();
            let mirrors = mirrors.clone();
            let secret_store = secret_store.clone();
            async move { push_mirrors_for_event(git_backend.as_ref(), mirrors.as_ref(), secret_store.as_ref(), &payload).await }
        })
        .await;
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
                None => RemoteCredentials { username: Some("git".to_string()), password_or_token: Some(text) },
            }
        }
        Err(e) => {
            tracing::error!(error = %e, "push-mirror indexer: failed to resolve remote credentials, falling back to anonymous");
            RemoteCredentials::default()
        }
    }
}

async fn push_mirrors_for_event(git_backend: &dyn GitBackend, mirrors: &dyn MirrorRepository, secret_store: &dyn SecretStore, payload: &[u8]) -> HandlerOutcome {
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
    let push_mirrors: Vec<_> = configs.into_iter().filter(|m| m.direction == MirrorDirection::Push).collect();
    if push_mirrors.is_empty() {
        return HandlerOutcome::Handled;
    }

    let refspecs = full_mirror_refspecs();
    for mirror in push_mirrors {
        let creds = resolve_credentials(secret_store, mirror.credentials_secret_id).await;
        match git_backend.push_to_remote(repo_id, &mirror.remote_url, creds, &refspecs).await {
            Ok(report) => {
                tracing::info!(mirror_id = %mirror.id, repo_id = %repo_id, updated = report.updated_refs.len(), "push-mirror indexer: pushed");
                if let Err(e) = mirrors.record_sync_result(mirror.id, "success", chrono::Utc::now()).await {
                    tracing::error!(error = %e, mirror_id = %mirror.id, "push-mirror indexer: failed to record sync result");
                }
            }
            Err(e) => {
                if let Err(record_err) = mirrors.record_sync_result(mirror.id, &format!("error: {e}"), chrono::Utc::now()).await {
                    tracing::error!(error = %record_err, mirror_id = %mirror.id, "push-mirror indexer: failed to record sync result");
                }
                return HandlerOutcome::Retry(format!("push_to_remote failed for mirror {} (repo {repo_id}): {e}", mirror.id));
            }
        }
    }

    HandlerOutcome::Handled
}
