//! Decides again the product-process transitions that wait for `requires` when Evidence about one of their commits is recorded
//! (`evidence-gated-transitions`). The event is written by `metadata::evidence::record` in the transaction of the statement.
use crate::dlq::{ensure_topic_exists, run_with_dlq, HandlerOutcome};
use crate::events;
use common::RepoId;
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "evidence-recorded.dlq";

pub fn spawn_consumer(brokers: &str, spec: Arc<spec::SpecStore>) -> tokio::task::JoinHandle<()> {
    spawn_consumer_on(brokers, events::EVIDENCE_RECORDED_TOPIC, "product-process-evidence", DLQ_TOPIC, spec)
}

/// Split out from [`spawn_consumer`] so a test can name its own topic and group and leave the production ones alone.
#[allow(clippy::panic, clippy::unwrap_used)]
fn spawn_consumer_on(brokers: &str, topic: &str, group_id: &str, dlq_topic: &str, spec: Arc<spec::SpecStore>) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|error| panic!("failed to create the product-process evidence consumer: {error}"));
    let brokers = brokers.to_string();
    let topic = topic.to_string();
    let dlq_topic = dlq_topic.to_string();
    tokio::spawn(async move {
        // The topic is in no provisioning list and appears only when something first records Evidence about a commit; subscribing to a
        // missing topic logs `UnknownTopicOrPartition` and leaves the group dead. Provision it first, as `run_with_dlq` does for the dead-letter one.
        ensure_topic_exists(&brokers, &topic).await.unwrap_or_else(|error| panic!("failed to provision the evidence topic {topic}: {error}"));
        consumer.subscribe(&[topic.as_str()]).expect("failed to subscribe to evidence events");
        run_with_dlq(consumer, &brokers, dlq_topic, MAX_RETRIES, move |_topic, payload, _attempt| {
            let spec = spec.clone();
            async move { handle(&payload, &spec).await }
        }).await;
    })
}

pub(crate) async fn handle(payload: &[u8], spec: &spec::SpecStore) -> HandlerOutcome {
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
    match spec.reevaluate_product_process_transitions_for_commit(repo_id, sha).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(error) => HandlerOutcome::Retry(format!("failed to decide transitions waiting for evidence: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The topic is written to only when Evidence about a commit is recorded, and it is in no provisioning list, so on a fresh broker it does
    /// not exist when the consumer starts.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_consumer_provisions_the_topic_it_reads() {
        crate::dlq::source_topic_test::assert_consumer_provisions_its_topic("evidence-topic", |brokers, topic, group_id, dlq_topic, pool| {
            spawn_consumer_on(brokers, topic, group_id, dlq_topic, Arc::new(spec::SpecStore::new(pool)))
        })
        .await;
    }
}
