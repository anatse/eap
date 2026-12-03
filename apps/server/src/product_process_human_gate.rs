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
mod tests {
    use super::*;

    /// On a fresh broker nothing creates the topic the consumer reads: it is not in `events::ALL_DOMAIN_EVENT_TOPICS`, and it appears
    /// only when something publishes to it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_consumer_provisions_the_topic_it_reads() {
        crate::dlq::source_topic_test::assert_consumer_provisions_its_topic("human-gate-topic", |brokers, topic, group_id, dlq_topic, pool| {
            spawn_consumer_on(brokers, topic, group_id, dlq_topic, pool)
        })
        .await;
    }
}
