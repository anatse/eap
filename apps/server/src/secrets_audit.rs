//! The real implementation of `secrets::SecretAuditSink` (P1-11). Lives
//! here, not in `crates/secrets`, because publishing to Kafka is
//! `apps/server`'s job — `secrets`'s only permitted workspace edge is
//! `common` (`xtask lint-deps`, `ARCHITECTURE.md` §4.1), so the trait
//! crosses the boundary and the concrete implementation is wired in at
//! composition time, same shape as every other trait in `state::AppState`.

use crate::events::{EventProducer, SecretDecrypted};
use async_trait::async_trait;
use common::SecretId;
use secrets::SecretAuditSink;

pub struct KafkaAuditSink {
    producer: EventProducer,
}

impl KafkaAuditSink {
    pub fn new(producer: EventProducer) -> Self {
        Self { producer }
    }
}

#[async_trait]
impl SecretAuditSink for KafkaAuditSink {
    async fn record_decrypt(&self, id: SecretId) {
        let event = SecretDecrypted { secret_id: id.to_string() };
        // A publish failure here must never fail the `resolve` call it's
        // auditing -- the caller already has their plaintext by the time
        // this runs (`KmsEnvelopeSecretStore::resolve` calls the sink
        // after decrypting, per its own doc). Logged loudly instead: a
        // missed audit event is a real gap (see `events::SecretDecrypted`'s
        // doc on why it's not outbox-backed), not a silent one.
        if let Err(e) = self.producer.publish_secret_decrypted(&event).await {
            tracing::warn!(error = %e, secret_id = %id, "failed to publish SecretDecrypted audit event");
        }
    }
}
