//! Audit service (P1-13, `ARCHITECTURE.md` §4.2 — the "poison-message
//! handling... halts... audit indefinitely" paragraph already assumed
//! this exists). Two halves: [`spawn_consumer`] mirrors every domain
//! event onto the `audit_event` table; the REST handlers below let it be
//! queried, paginated, newest first.
//!
//! **Every domain event, verbatim, no per-type parsing.** The consumer
//! subscribes to `events::ALL_DOMAIN_EVENT_TOPICS` — the same shared list
//! `EventProducer::new` provisions from — and stores each message's own
//! topic name as `event_type` and its raw JSON payload as-is (`JSONB`).
//! This is deliberate: a typed per-event-type table would need its own
//! schema migration every time a new domain event shipped, which is
//! exactly the coupling an audit trail — "what happened, when, verbatim"
//! — doesn't need. The **completeness gate** the DoD asks for
//! ("build fails if a new domain event ships without an audit handler")
//! is `ALL_DOMAIN_EVENT_TOPICS` itself plus this module's own test that
//! publishes one message per topic in that list and asserts each produces
//! a row: a topic present in the list but never wired through here would
//! fail that test; a topic that's added to `events.rs` but never added to
//! `ALL_DOMAIN_EVENT_TOPICS` is the one gap this mechanism structurally
//! cannot see — the same honest limit `GATED_ROUTES`'s own doc comment
//! names for the identical reason (Finding 6, 2026-07-29 review).
//!
//! **Access control: authenticated, not further gated.** There is no
//! platform-wide admin concept in this system — `ARCHITECTURE.md` §4.4a
//! names that explicitly as "a larger decision, deliberately not taken
//! here" when it justified root-org bootstrap the same way. Audit data is
//! platform-wide (`PolicyChanged`/`SecretDecrypted` aren't repo- or
//! org-scoped), so there is no existing `Resource` variant to check it
//! against either. Gating on authentication only is a real, named scope
//! limit, not an oversight — tightening it is future work for whichever
//! task first gives this platform a superuser/platform-admin authority.

use crate::authn;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events;
use crate::state::AppState;
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use rdkafka::consumer::{Consumer, StreamConsumer};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

const MAX_RETRIES: u32 = 3;
const AUDIT_DLQ_TOPIC: &str = "audit-events.dlq";
const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

/// Spawns the background consumer loop, for the life of the process — the
/// same shape as `outbox::spawn_relay`/`policy_relay::spawn_consumer`.
/// `group_id` is a shared (not per-node) `group.id` deliberately — unlike
/// `policy_relay`'s broadcast requirement, an audit row should be
/// written exactly once per event, not once per node, so this is a normal
/// load-balanced Kafka consumer group. Real production always passes the
/// literal `"audit-service"` (`main()`'s own call), so every real cluster
/// node shares one group as designed; a caller is responsible for its own
/// isolation otherwise — see this function's own callers in `#[cfg(test)]`
/// code for why a shared literal there is a real, previously-diagnosed-as-
/// "just flaky" bug: every `#[tokio::test]` that joined the identical
/// hardcoded name competed with every other one running concurrently in
/// the same test binary (Kafka only ever assigns one of the topics' own
/// single partitions to one group member at a time), each join/leave
/// forcing a real rebalance the group might not stabilize from before a
/// short test's own deadline — found by hand: still reproduced with zero
/// other consumers of this group anywhere *except* two of this crate's
/// own tests running in parallel against each other.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(brokers: &str, db_pool: PgPool, group_id: &str) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_offset_reset(brokers, db_pool, group_id, "earliest")
}

/// Test-only variant: a fresh test group must not replay the unbounded
/// history accumulated by earlier tests on the shared development broker.
/// Production always uses [`spawn_consumer`] and therefore keeps the
/// completeness-preserving `earliest` behavior.
#[cfg(test)]
pub fn spawn_consumer_from_latest(brokers: &str, db_pool: PgPool, group_id: &str) -> tokio::task::JoinHandle<()> {
    spawn_consumer_with_offset_reset(brokers, db_pool, group_id, "latest")
}

/// Backlog item 6 (`tasks/impove_05_09.md`): boot-time wiring failure
/// (the Kafka client itself can't be constructed) -- see
/// `main.rs::blob_store_config_from`'s own doc for why this codebase
/// allows `panic`/`unwrap_used` here rather than silencing the deny
/// project-wide.
#[allow(clippy::panic, clippy::unwrap_used)]
fn spawn_consumer_with_offset_reset(brokers: &str, db_pool: PgPool, group_id: &str, offset_reset: &str) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        // "earliest": an audit trail's whole point is completeness: a node
        // (re)starting must not silently skip events published while it
        // was down, unlike `policy_relay`'s in-memory-cache case where
        // that would just be redundant work.
        .set("auto.offset.reset", offset_reset)
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the audit consumer: {e}"));
    consumer.subscribe(events::ALL_DOMAIN_EVENT_TOPICS).expect("failed to subscribe to the domain event topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, AUDIT_DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, _attempt| {
            let db_pool = db_pool.clone();
            async move {
                // Not deserialized into a specific event struct — see the
                // module doc for why. Only validated as *some* well-formed
                // JSON, which is the actual poison/not-poison line: every
                // real producer in this codebase (`events.rs`) always
                // `serde_json::to_vec`s a real struct, so malformed JSON
                // here means something is genuinely wrong with the
                // message, not just "a shape this handler doesn't know."
                let value: serde_json::Value = match serde_json::from_slice(&payload) {
                    Ok(v) => v,
                    Err(e) => return HandlerOutcome::Poison(format!("malformed JSON payload on topic {topic}: {e}")),
                };
                match sqlx::query("INSERT INTO audit_event (event_type, payload) VALUES ($1, $2)")
                    .bind(&topic)
                    .bind(&value)
                    .execute(&db_pool)
                    .await
                {
                    Ok(_) => HandlerOutcome::Handled,
                    Err(e) => HandlerOutcome::Retry(format!("failed to insert audit_event row for topic {topic}: {e}")),
                }
            }
        })
        .await;
    })
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct AuditEventResponse {
    pub id: Uuid,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct ListAuditEventsQuery {
    /// Keyset pagination cursor: return rows strictly older than this
    /// timestamp. Omit for the first (newest) page.
    before: Option<DateTime<Utc>>,
    /// Filter to one event type (a topic name, e.g. `repository-updated`).
    event_type: Option<String>,
    limit: Option<i64>,
}

/// `GET /audit-events?before=&event_type=&limit=` — newest first, keyset
/// paginated on `occurred_at` (an index-backed `ORDER BY ... LIMIT`, not
/// an `OFFSET` that gets slower as an admin pages deeper into history).
/// The response's last row's `occurred_at` is the next call's `before`.
pub async fn list_audit_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListAuditEventsQuery>,
) -> impl IntoResponse {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let result = match (&query.before, &query.event_type) {
        (Some(before), Some(event_type)) => {
            sqlx::query_as::<_, AuditEventResponse>(
                "SELECT id, event_type, payload, occurred_at FROM audit_event \
                 WHERE occurred_at < $1 AND event_type = $2 ORDER BY occurred_at DESC LIMIT $3",
            )
            .bind(before)
            .bind(event_type)
            .bind(limit)
            .fetch_all(&state.db_pool)
            .await
        }
        (Some(before), None) => {
            sqlx::query_as::<_, AuditEventResponse>(
                "SELECT id, event_type, payload, occurred_at FROM audit_event \
                 WHERE occurred_at < $1 ORDER BY occurred_at DESC LIMIT $2",
            )
            .bind(before)
            .bind(limit)
            .fetch_all(&state.db_pool)
            .await
        }
        (None, Some(event_type)) => {
            sqlx::query_as::<_, AuditEventResponse>(
                "SELECT id, event_type, payload, occurred_at FROM audit_event \
                 WHERE event_type = $1 ORDER BY occurred_at DESC LIMIT $2",
            )
            .bind(event_type)
            .bind(limit)
            .fetch_all(&state.db_pool)
            .await
        }
        (None, None) => {
            sqlx::query_as::<_, AuditEventResponse>("SELECT id, event_type, payload, occurred_at FROM audit_event ORDER BY occurred_at DESC LIMIT $1")
                .bind(limit)
                .fetch_all(&state.db_pool)
                .await
        }
    };

    match result {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "audit-events query failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use rdkafka::producer::{FutureProducer, FutureRecord};
    use rdkafka::{ClientConfig, Message};
    use std::time::Duration;
    use uuid::Uuid;

    const BROKERS: &str = "127.0.0.1:9092";

    fn test_producer() -> FutureProducer {
        ClientConfig::new().set("bootstrap.servers", BROKERS).set("message.timeout.ms", "5000").create().expect("failed to build test producer")
    }

    async fn publish(producer: &FutureProducer, topic: &str, key: &str, payload: &[u8]) {
        let record = FutureRecord::to(topic).key(key).payload(payload);
        producer.send(record, Duration::from_secs(5)).await.expect("failed to publish test message");
    }

    async fn wait_for_row(pool: &PgPool, event_type: &str, marker: &str, deadline: tokio::time::Instant) -> AuditEventResponse {
        loop {
            let rows: Vec<AuditEventResponse> = sqlx::query_as(
                "SELECT id, event_type, payload, occurred_at FROM audit_event WHERE event_type = $1 AND payload::text LIKE $2",
            )
            .bind(event_type)
            .bind(format!("%{marker}%"))
            .fetch_all(pool)
            .await
            .unwrap();
            if let Some(row) = rows.into_iter().next() {
                return row;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("no audit_event row for event_type={event_type} containing marker {marker:?} within the deadline");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The DoD's completeness gate, proven the strongest available way:
    /// publish one real, distinguishable message on **every** topic
    /// `events::ALL_DOMAIN_EVENT_TOPICS` names, and confirm each one
    /// actually produces an `audit_event` row with the right
    /// `event_type` and the original payload intact. If a future domain
    /// event's topic is added to that shared list but this consumer
    /// somehow stopped handling it, this test would catch it — the one
    /// thing it structurally cannot catch is a topic that's never added
    /// to the list at all (see the module doc).
    #[tokio::test]
    async fn every_domain_event_topic_produces_an_audit_row() {
        let pool = test_support::ephemeral_db_pool().await;
        // A fresh group id per test, not the real production literal --
        // see spawn_consumer's own doc: sharing "audit-service" here
        // means competing for single-partition-topic assignment against
        // every other test doing the identical thing, a real, previously
        // misdiagnosed source of this test's own flakiness.
        spawn_consumer_from_latest(BROKERS, pool.clone(), &format!("audit-service-test-{}", Uuid::new_v4()));
        let producer = test_producer();

        // Give the consumer a moment to join before publishing -- same
        // reasoning used throughout this workspace's Kafka tests.
        tokio::time::sleep(Duration::from_secs(2)).await;

        let marker = Uuid::new_v4().simple().to_string();
        for topic in events::ALL_DOMAIN_EVENT_TOPICS {
            let payload = serde_json::json!({ "marker": marker, "topic": topic });
            publish(&producer, topic, &marker, serde_json::to_vec(&payload).unwrap().as_slice()).await;
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        for topic in events::ALL_DOMAIN_EVENT_TOPICS {
            let row = wait_for_row(&pool, topic, &marker, deadline).await;
            assert_eq!(row.event_type, *topic);
            assert_eq!(row.payload["marker"], marker);
            assert_eq!(row.payload["topic"], *topic);
        }
    }

    /// A malformed payload on one of the real domain-event topics is
    /// dead-lettered, not silently dropped and not fatal to the
    /// consumer -- a well-formed message on the same topic right after
    /// it must still produce a row.
    #[tokio::test]
    async fn a_malformed_domain_event_is_dead_lettered_and_processing_continues() {
        let pool = test_support::ephemeral_db_pool().await;
        // A fresh group id per test, not the real production literal --
        // see spawn_consumer's own doc: sharing "audit-service" here
        // means competing for single-partition-topic assignment against
        // every other test doing the identical thing, a real, previously
        // misdiagnosed source of this test's own flakiness.
        spawn_consumer_from_latest(BROKERS, pool.clone(), &format!("audit-service-test-{}", Uuid::new_v4()));
        let producer = test_producer();
        tokio::time::sleep(Duration::from_secs(2)).await;

        let marker = Uuid::new_v4().simple().to_string();
        publish(&producer, events::POLICY_CHANGED_TOPIC, &marker, b"not valid json at all").await;
        let payload = serde_json::json!({ "marker": marker, "org_path": "acme" });
        publish(&producer, events::POLICY_CHANGED_TOPIC, &marker, serde_json::to_vec(&payload).unwrap().as_slice()).await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let row = wait_for_row(&pool, events::POLICY_CHANGED_TOPIC, &marker, deadline).await;
        assert_eq!(row.payload["marker"], marker);

        // And the malformed one actually landed on the DLQ.
        let dlq_consumer: StreamConsumer = ClientConfig::new()
            .set("bootstrap.servers", BROKERS)
            .set("group.id", format!("audit-dlq-check-{}", Uuid::new_v4()))
            .set("auto.offset.reset", "earliest")
            .create()
            .unwrap();
        dlq_consumer.subscribe(&[AUDIT_DLQ_TOPIC]).unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(10), dlq_consumer.recv())
            .await
            .expect("timed out waiting for the dead-lettered message")
            .expect("consumer error");
        assert_eq!(msg.payload(), Some(b"not valid json at all".as_slice()));
    }
}
