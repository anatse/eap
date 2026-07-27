//! Domain events published to the event bus (`ARCHITECTURE.md` §4.2 —
//! Kafka protocol, Redpanda by default). Phase 0 (P0-5) has exactly one
//! event: `RepositoryUpdated`, published once per updated ref that a
//! repo's `post-receive` hook reports back to us.

use rdkafka::admin::{AdminClient, AdminOptions, NewTopic, TopicReplication};
use rdkafka::producer::{FutureProducer, FutureRecord};
use rdkafka::ClientConfig;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const REPOSITORY_UPDATED_TOPIC: &str = "repository-updated";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepositoryUpdated {
    pub repo: String,
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub old: String,
    pub new: String,
}

#[derive(Clone)]
pub struct EventProducer {
    producer: FutureProducer,
}

impl EventProducer {
    /// Constructs the producer and **explicitly provisions the topic** —
    /// discovered for real (not hypothetically) on a genuinely fresh
    /// Redpanda broker in Phase 0's clean-checkout verification: relying
    /// on `auto.create.topics.enable` means the very first publish races
    /// topic creation/leader election, and many production Kafka clusters
    /// disable auto-creation entirely as a matter of policy — silently
    /// dropping every event with no error if we depended on it. Idempotent:
    /// "already exists" from a concurrent creator is not an error.
    pub async fn new(brokers: &str) -> Result<Self, String> {
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .set("message.timeout.ms", "5000")
            .create()
            .map_err(|e| format!("failed to construct Kafka producer: {e}"))?;

        Self::ensure_topic_exists(brokers).await?;

        Ok(Self { producer })
    }

    async fn ensure_topic_exists(brokers: &str) -> Result<(), String> {
        let admin: AdminClient<rdkafka::client::DefaultClientContext> = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .create()
            .map_err(|e| format!("failed to construct Kafka admin client: {e}"))?;

        let new_topic = NewTopic::new(REPOSITORY_UPDATED_TOPIC, 1, TopicReplication::Fixed(1));
        let results = admin
            .create_topics(&[new_topic], &AdminOptions::new())
            .await
            .map_err(|e| format!("failed to create topic {REPOSITORY_UPDATED_TOPIC}: {e}"))?;

        for result in results {
            match result {
                Ok(_) => {}
                // RDKafkaErrorCode::TopicAlreadyExists — a concurrent
                // creator (another node, an earlier run) got there first.
                // Not our error to report.
                Err((topic, err)) if err.to_string().contains("already exists") => {
                    tracing::debug!(topic = %topic, "topic already existed");
                }
                Err((topic, err)) => {
                    return Err(format!("failed to create topic {topic}: {err}"));
                }
            }
        }
        Ok(())
    }

    /// Publishes one event, keyed by repo slug (so a future consumer can
    /// rely on per-repo ordering if it partitions on the key).
    pub async fn publish_repository_updated(&self, event: &RepositoryUpdated) -> Result<(), String> {
        let payload = serde_json::to_vec(event).map_err(|e| e.to_string())?;
        self.producer
            .send(
                FutureRecord::to(REPOSITORY_UPDATED_TOPIC)
                    .key(&event.repo)
                    .payload(&payload),
                Duration::from_secs(5),
            )
            .await
            .map_err(|(e, _)| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
impl EventProducer {
    /// Skips topic provisioning (no network call at all) — for tests that
    /// need an `AppState` but never actually publish (e.g. `healthz`), so
    /// they don't pick up a live-Kafka dependency they don't need. Same
    /// discipline as `JwtVerifier::empty_for_test()` and the lazy DB pool
    /// helper, applied consistently rather than reinvented per-module.
    pub(crate) fn new_without_ensuring_topic(brokers: &str) -> Result<Self, String> {
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .set("message.timeout.ms", "5000")
            .create()
            .map_err(|e| format!("failed to construct Kafka producer: {e}"))?;
        Ok(Self { producer })
    }
}
