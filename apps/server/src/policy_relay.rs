//! Cross-node authorization-cache invalidation (P1-6, `ARCHITECTURE.md`
//! §4.4a). `role_bindings.rs` and `orgs.rs` call [`notify_policy_changed`]
//! after any write that can change an authorization decision; this module
//! is the other end — a background consumer that turns those events, once
//! they land on `POLICY_CHANGED_TOPIC`, into `Authorizer::invalidate` calls
//! on *this* node's own cache.
//!
//! **Broadcast, not load-balanced.** A cache-invalidation signal has to
//! reach *every* node, not be split across them the way Kafka's consumer
//! groups normally partition a topic's work — so [`spawn_consumer`] gives
//! each process its own unique `group.id` (derived from `AppState::node_id`,
//! P0-5's per-process holder identity, reused here for the same "one per
//! process, fresh per restart" reason PFIX-7 minted it). A shared group id
//! would mean only *one* node ever invalidates for a given event, leaving
//! every other node's cache silently stale — exactly the bug this exists to
//! prevent.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{EventProducer, PolicyChanged, POLICY_CHANGED_TOPIC};
use auth::authz::Authorizer;
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;

/// Invalidates **this node's** cache first (synchronous — so the very next
/// decision on this process is correct regardless of what Kafka does next),
/// then best-effort publishes so every other node does the same. See
/// `PolicyChanged`'s doc for why a publish failure here is a log line, not
/// a propagated error: Postgres already holds the durable truth, and every
/// node — including a node that misses this specific publish — self-heals
/// within its own memo TTL.
pub async fn notify_policy_changed(authorizer: &dyn Authorizer, producer: &EventProducer, org_path: &str) {
    if let Err(e) = authorizer.invalidate(org_path).await {
        tracing::error!(error = %e, org_path = %org_path, "failed to invalidate this node's authorization cache");
    }
    if let Err(e) = producer.publish_policy_changed(&PolicyChanged { org_path: org_path.to_string() }).await {
        tracing::warn!(
            error = %e, org_path = %org_path,
            "failed to publish PolicyChanged — other nodes will self-heal via their memo TTL"
        );
    }
}

/// How many times a transient `invalidate` failure (see the handler below)
/// is retried before this node gives up and dead-letters the event. Small
/// on purpose: an in-memory cache write essentially never fails
/// transiently, so this bound exists for the DLQ wrapper's general
/// contract, not because real retries are expected to matter here.
const MAX_RETRIES: u32 = 3;

/// Spawns the background consumer loop, for the life of the process — the
/// same shape as `outbox::spawn_relay`. `node_id` becomes (part of) the
/// consumer group id; see the module doc for why it must be unique per
/// process rather than shared.
///
/// **P1-12 (`ARCHITECTURE.md` §4.2), retrofitted onto `dlq::run_with_dlq`
/// — the 2026-07-29 review's Finding 10.** Before this, a malformed
/// `PolicyChanged` payload was a silent `continue`: low-severity (a
/// dropped invalidation only costs staleness up to the memo TTL, §4.4a)
/// and self-healing, but exactly the un-dead-lettered poison-message gap
/// P1-12 exists to close everywhere. Now a malformed payload is
/// classified [`HandlerOutcome::Poison`] and dead-lettered onto
/// `policy-changed.dlq` instead of vanishing with only a log line.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(brokers: &str, node_id: &str, authorizer: Arc<dyn Authorizer>) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", format!("policy-relay-{node_id}"))
        // "latest": a node that just started already built its enforcer
        // fresh from current Postgres state (`CasbinAuthorizer::new`), so
        // replaying historical `PolicyChanged` events would only be a
        // harmless pile of redundant reloads, not a correctness need.
        .set("auto.offset.reset", "latest")
        // `run_with_dlq` commits explicitly, exactly once per message,
        // only after that message is handled or dead-lettered — see its
        // own doc for why auto-commit-on-a-timer isn't safe here.
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the PolicyChanged consumer: {e}"));
    consumer.subscribe(&[POLICY_CHANGED_TOPIC]).expect("failed to subscribe to the policy-changed topic");

    let brokers = brokers.to_string();
    let dlq_topic = format!("{POLICY_CHANGED_TOPIC}.dlq");
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, dlq_topic, MAX_RETRIES, move |_topic, payload, _attempt| {
            let authorizer = authorizer.clone();
            async move {
                let event: PolicyChanged = match serde_json::from_slice(&payload) {
                    Ok(event) => event,
                    Err(e) => return HandlerOutcome::Poison(format!("malformed PolicyChanged payload: {e}")),
                };
                match authorizer.invalidate(&event.org_path).await {
                    Ok(()) => HandlerOutcome::Handled,
                    Err(e) => HandlerOutcome::Retry(format!("failed to invalidate cache for org_path {}: {e}", event.org_path)),
                }
            }
        })
        .await;
    })
}
