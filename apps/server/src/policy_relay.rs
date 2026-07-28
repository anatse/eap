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

use crate::events::{EventProducer, PolicyChanged, POLICY_CHANGED_TOPIC};
use auth::authz::Authorizer;
use rdkafka::consumer::{Consumer, StreamConsumer};
use rdkafka::Message;
use std::sync::Arc;
use std::time::Duration;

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

/// Spawns the background consumer loop, for the life of the process — the
/// same shape as `outbox::spawn_relay`. `node_id` becomes (part of) the
/// consumer group id; see the module doc for why it must be unique per
/// process rather than shared.
pub fn spawn_consumer(brokers: &str, node_id: &str, authorizer: Arc<dyn Authorizer>) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", format!("policy-relay-{node_id}"))
        // "latest": a node that just started already built its enforcer
        // fresh from current Postgres state (`CasbinAuthorizer::new`), so
        // replaying historical `PolicyChanged` events would only be a
        // harmless pile of redundant reloads, not a correctness need.
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "true")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the PolicyChanged consumer: {e}"));
    consumer.subscribe(&[POLICY_CHANGED_TOPIC]).expect("failed to subscribe to the policy-changed topic");

    tokio::spawn(async move {
        loop {
            match consumer.recv().await {
                Ok(message) => {
                    let Some(payload) = message.payload() else { continue };
                    match serde_json::from_slice::<PolicyChanged>(payload) {
                        Ok(event) => {
                            if let Err(e) = authorizer.invalidate(&event.org_path).await {
                                tracing::error!(
                                    error = %e, org_path = %event.org_path,
                                    "failed to invalidate this node's cache on a received PolicyChanged"
                                );
                            }
                        }
                        Err(e) => tracing::error!(error = %e, "malformed PolicyChanged payload, skipping"),
                    }
                }
                Err(e) => {
                    // A broker hiccup shouldn't turn into a tight,
                    // log-spamming loop while it recovers.
                    tracing::error!(error = %e, "PolicyChanged consumer recv error");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    })
}
