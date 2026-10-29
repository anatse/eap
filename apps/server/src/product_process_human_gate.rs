//! Dispatches durable human review decisions into pinned after-phase tasks.
use crate::dlq::{ensure_topic_exists, run_with_dlq, HandlerOutcome};
use crate::events;
use sqlx::PgPool;
use rdkafka::consumer::{Consumer, StreamConsumer};
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "product-process-human-gate.dlq";

pub fn spawn_consumer(brokers: &str, pool: PgPool) -> tokio::task::JoinHandle<()> {
    spawn_consumer_on(brokers, events::PRODUCT_PROCESS_HUMAN_GATE_TOPIC, "product-process-human-gate", DLQ_TOPIC, pool)
}

/// Split out from [`spawn_consumer`] so a test can name its own topic and group and leave the production ones alone.
#[allow(clippy::panic, clippy::unwrap_used)]
fn spawn_consumer_on(brokers: &str, topic: &str, group_id: &str, dlq_topic: &str, pool: PgPool) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|error| panic!("failed to create the product-process human gate consumer: {error}"));
    let brokers = brokers.to_string();
    let topic = topic.to_string();
    let dlq_topic = dlq_topic.to_string();
    tokio::spawn(async move {
        // The topic is in no provisioning list and appears only when something first publishes to it; subscribing to a missing topic
        // logs `UnknownTopicOrPartition` and leaves the group dead. Provision it first, as `run_with_dlq` does for the dead-letter one.
        ensure_topic_exists(&brokers, &topic).await.unwrap_or_else(|error| panic!("failed to provision the human gate topic {topic}: {error}"));
        consumer.subscribe(&[topic.as_str()]).expect("failed to subscribe to product-process human gate events");
        run_with_dlq(consumer, &brokers, dlq_topic, MAX_RETRIES, move |_topic, payload, _attempt| {
            let pool = pool.clone();
            async move { handle(&payload, &pool).await }
        }).await;
    })
}

async fn handle(payload: &[u8], pool: &PgPool) -> HandlerOutcome {
    let value: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(value) => value,
        Err(error) => return HandlerOutcome::Poison(format!("invalid human gate event JSON: {error}")),
    };
    let parse = |key: &str| -> Result<Uuid, String> {
        value.get(key).and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("human gate event has no {key}"))?
            .parse().map_err(|error| format!("invalid {key} in human gate event: {error}"))
    };
    let execution_id = match parse("execution_id") { Ok(id) => id, Err(error) => return HandlerOutcome::Poison(error) };
    let review_id = match parse("review_id") { Ok(id) => id, Err(error) => return HandlerOutcome::Poison(error) };
    let mr_id = match parse("mr_id") { Ok(id) => id, Err(error) => return HandlerOutcome::Poison(error) };
    if value.get("state").and_then(serde_json::Value::as_str) != Some("approved") {
        return HandlerOutcome::Handled;
    }
    match spec::SpecStore::new(pool.clone()).queue_product_process_human_review_hooks(execution_id, review_id, mr_id).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(error) => HandlerOutcome::Retry(format!("failed to queue pinned human review hooks: {error}")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use rdkafka::admin::{AdminClient, AdminOptions};
    use rdkafka::consumer::BaseConsumer;
    use rdkafka::ClientConfig;
    use std::time::Duration;

    const BROKERS: &str = "127.0.0.1:9092";

    /// Stops the consumer task and deletes the two topics the test names, also when an assertion fails. A fresh thread and runtime:
    /// `drop` is sync and may run inside the `#[tokio::test]` runtime.
    struct Cleanup {
        topics: Vec<String>,
        task: tokio::task::AbortHandle,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.task.abort();
            let topics = std::mem::take(&mut self.topics);
            // Joined: a detached thread dies with the test process before the delete lands and the topics stay on the broker.
            let _ = std::thread::spawn(move || {
                let Ok(admin) = ClientConfig::new().set("bootstrap.servers", BROKERS).create::<AdminClient<rdkafka::client::DefaultClientContext>>() else { return };
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                let names: Vec<&str> = topics.iter().map(String::as_str).collect();
                for _ in 0..3 {
                    std::thread::sleep(Duration::from_millis(500));
                    let _ = rt.block_on(admin.delete_topics(&names, &AdminOptions::new()));
                }
            })
            .join();
        }
    }

    async fn topic_exists(topic: &str) -> bool {
        let topic = topic.to_string();
        tokio::task::spawn_blocking(move || {
            let probe: BaseConsumer = ClientConfig::new().set("bootstrap.servers", BROKERS).set("group.id", "human-gate-topic-probe").create().unwrap();
            let metadata = rdkafka::consumer::Consumer::fetch_metadata(&probe, Some(&topic), Duration::from_secs(3)).unwrap();
            metadata.topics().iter().any(|t| t.name() == topic && t.error().is_none())
        })
        .await
        .unwrap()
    }

    /// On a fresh broker nothing creates the topic the consumer reads: it is not in `events::ALL_DOMAIN_EVENT_TOPICS`, and it appears
    /// only when something publishes to it. Until then the consumer subscribes to a topic that is not there and the group stays dead.
    /// The consumer must provision its own source topic, as it already does for the dead-letter one.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_consumer_provisions_the_topic_it_reads() {
        let suffix = Uuid::new_v4();
        let topic = format!("human-gate-topic-test-{suffix}");
        let dlq_topic = format!("{topic}.dlq");
        let pool = test_support::ephemeral_db_pool().await;
        assert!(!topic_exists(&topic).await, "the fixture topic must not exist before the consumer starts");

        let task = spawn_consumer_on(BROKERS, &topic, &format!("human-gate-topic-test-group-{suffix}"), &dlq_topic, pool);
        let _cleanup = Cleanup { topics: vec![topic.clone(), dlq_topic], task: task.abort_handle() };

        let mut provisioned = false;
        for _ in 0..20 {
            if topic_exists(&topic).await {
                provisioned = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert!(provisioned, "the consumer started on a missing topic and never provisioned it");
    }
}
