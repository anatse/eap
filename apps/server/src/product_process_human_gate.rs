//! Dispatches durable human review decisions into pinned after-phase tasks.
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events;
use sqlx::PgPool;
use rdkafka::consumer::{Consumer, StreamConsumer};
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "product-process-human-gate.dlq";

#[allow(clippy::panic, clippy::unwrap_used)]
pub fn spawn_consumer(brokers: &str, pool: PgPool) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "product-process-human-gate")
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|error| panic!("failed to create the product-process human gate consumer: {error}"));
    consumer.subscribe(&[events::PRODUCT_PROCESS_HUMAN_GATE_TOPIC])
        .expect("failed to subscribe to product-process human gate events");
    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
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
