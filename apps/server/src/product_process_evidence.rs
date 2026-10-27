//! Decides again the product-process transitions that wait for `requires` when Evidence about one of their commits is recorded
//! (`evidence-gated-transitions`). The event is written by `metadata::evidence::record` in the transaction of the statement.
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events;
use common::RepoId;
use rdkafka::consumer::{Consumer, StreamConsumer};
use sqlx::PgPool;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "evidence-recorded.dlq";

#[allow(clippy::panic, clippy::unwrap_used)]
pub fn spawn_consumer(brokers: &str, pool: PgPool) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "product-process-evidence")
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|error| panic!("failed to create the product-process evidence consumer: {error}"));
    consumer.subscribe(&[events::EVIDENCE_RECORDED_TOPIC])
        .expect("failed to subscribe to evidence events");
    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, _attempt| {
            let pool = pool.clone();
            async move { handle(&payload, &pool).await }
        }).await;
    })
}

pub(crate) async fn handle(payload: &[u8], pool: &PgPool) -> HandlerOutcome {
    let value: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(value) => value,
        Err(error) => return HandlerOutcome::Poison(format!("invalid evidence event JSON: {error}")),
    };
    let repo_id = match value.get("repo_id").and_then(serde_json::Value::as_str).map(str::parse::<Uuid>) {
        Some(Ok(id)) => RepoId::new(id),
        Some(Err(error)) => return HandlerOutcome::Poison(format!("invalid repo_id in evidence event: {error}")),
        None => return HandlerOutcome::Poison("evidence event has no repo_id".into()),
    };
    let Some(sha) = value.get("sha").and_then(serde_json::Value::as_str) else {
        return HandlerOutcome::Poison("evidence event has no sha".into());
    };
    match spec::SpecStore::new(pool.clone()).reevaluate_product_process_transitions_for_commit(repo_id, sha).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(error) => HandlerOutcome::Retry(format!("failed to decide transitions waiting for evidence: {error}")),
    }
}
