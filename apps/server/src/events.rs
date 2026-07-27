//! Domain events published to the event bus (`ARCHITECTURE.md` §4.2 —
//! Kafka protocol, Redpanda by default). Phase 0 (P0-5) has exactly one
//! event: `RepositoryUpdated`, published once per updated ref that a
//! repo's `post-receive` hook reports back to us.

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
    pub fn new(brokers: &str) -> Result<Self, rdkafka::error::KafkaError> {
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .set("message.timeout.ms", "5000")
            .create()?;
        Ok(Self { producer })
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
