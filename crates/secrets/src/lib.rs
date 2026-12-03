//! `SecretStore` — never plaintext in Postgres (`ARCHITECTURE.md` §4.10).
//! Trait carved out in P1-1 alongside the other four target trait crates;
//! P1-11 lands the first real implementation, [`KmsEnvelopeSecretStore`]:
//! a fresh, random 256-bit data-encryption-key (DEK) per secret,
//! AES-256-GCM-encrypts the plaintext under it, then wraps the DEK itself
//! with a KMS-held key-encryption-key (KEK) via Vault's Transit engine —
//! the KEK never leaves the KMS, and Postgres only ever sees
//! `{ciphertext, nonce, wrapped_dek}`, exactly §4.10's diagram.
//!
//! **Dev-KMS choice (recorded, `tasks/phase-1-context.md`): Vault
//! dev-mode Transit** — `docker-compose.yml`'s `vault` service +
//! `scripts/init-vault-transit.sh`. Chosen over a LocalStack KMS or a
//! static dev KEK file because it dual-purposes as the target for
//! `SecretStore`'s eventual real-Vault implementation (§4.10: "a **Vault**
//! impl... and a **KMS-envelope** impl for installs without Vault") — the
//! same Transit API, just not in dev mode.
//!
//! **`secrets` owns the `secret` table directly** (raw `sqlx` below, the
//! same shape `crates/auth::pat` already uses for `personal_access_token`),
//! not through `metadata`. This settles the 2026-07-29 cross-architecture
//! review's Finding 9, deliberately left open for whoever picked up P1-11:
//! a trait crate may own tables private to its own domain, never queried
//! generically by another crate's trait; `metadata` stays the single
//! source of truth for entities *other* crates need to look up (repo,
//! org, ref), not for every table in the schema. `xtask lint-deps`
//! already only allows `secrets -> common` as a workspace edge — this is
//! what makes that shape real rather than aspirational.

mod vault;

pub use vault::VaultTransitConfig;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use async_trait::async_trait;
use common::{Error, Result, SecretId};
use rand_core::RngCore;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;
use vault::VaultTransitClient;
use zeroize::Zeroize;

const DEK_LEN: usize = 32; // AES-256
const NONCE_LEN: usize = 12; // GCM's standard 96-bit nonce

/// A resolved secret's plaintext, held only for the duration of the
/// caller's operation — zeroed on drop (`zeroize`), not just dropped, so
/// it doesn't linger in freed-but-unoverwritten memory.
pub struct SecretValue(Vec<u8>);

impl SecretValue {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for SecretValue {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Deliberately not `#[derive(Debug)]` — a derived impl would print the raw
/// plaintext bytes, defeating the whole point of this type. Implemented by
/// hand instead of skipped so `Result<SecretValue, _>::unwrap_err()` (used
/// throughout this crate's own tests) still works without ever touching
/// the `Ok` payload.
impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SecretValue").field(&"<redacted>").finish()
    }
}

#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Encrypts `plaintext` and stores only ciphertext — returns the
    /// opaque id later callers resolve through, e.g. a
    /// `MIRROR_CONFIG.credentials_secret_id` (§4.7).
    async fn put_secret(&self, plaintext: &[u8]) -> Result<SecretId>;

    /// Decrypts and returns the plaintext for the duration of the
    /// caller's operation only. Every call is a distinct, audited
    /// capability — see [`SecretAuditSink`].
    async fn resolve(&self, id: SecretId) -> Result<SecretValue>;

    async fn delete_secret(&self, id: SecretId) -> Result<()>;
}

/// Called once per successful [`SecretStore::resolve`] — an `AUDIT_EVENT`
/// per resolve, not per read of the ciphertext row (§4.10). A trait, not a
/// direct dependency on `apps/server`'s Kafka producer, because
/// `secrets`'s only permitted workspace edge is `common` (`xtask
/// lint-deps`, §4.1); `apps/server` supplies the real Kafka-backed
/// implementation at composition time, publishing the `SecretDecrypted`
/// domain event P1-13's audit consumer will pick up — the same
/// ship-the-event-ahead-of-its-consumer pattern P1-6's `PolicyChanged`
/// already established for `policy_relay`/P1-12.
#[async_trait]
pub trait SecretAuditSink: Send + Sync {
    async fn record_decrypt(&self, id: SecretId);
}

/// For contexts that need a working `SecretStore` with no real event bus
/// behind it (unit tests exercising only the envelope-crypto path).
pub struct NoopAuditSink;

#[async_trait]
impl SecretAuditSink for NoopAuditSink {
    async fn record_decrypt(&self, _id: SecretId) {}
}

pub struct KmsEnvelopeSecretStore {
    pool: PgPool,
    vault: VaultTransitClient,
    audit: Arc<dyn SecretAuditSink>,
}

impl KmsEnvelopeSecretStore {
    pub fn new(pool: PgPool, vault_config: VaultTransitConfig, audit: Arc<dyn SecretAuditSink>) -> Self {
        Self { pool, vault: VaultTransitClient::new(vault_config), audit }
    }
}

#[async_trait]
impl SecretStore for KmsEnvelopeSecretStore {
    async fn put_secret(&self, plaintext: &[u8]) -> Result<SecretId> {
        let mut dek = [0u8; DEK_LEN];
        rand_core::OsRng.fill_bytes(&mut dek);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand_core::OsRng.fill_bytes(&mut nonce_bytes);

        let cipher = Aes256Gcm::new_from_slice(&dek).expect("DEK_LEN is exactly AES-256's key size");
        let nonce = Nonce::try_from(nonce_bytes.as_slice()).expect("NONCE_LEN is exactly GCM's standard nonce size");
        let ciphertext = cipher.encrypt(&nonce, plaintext).map_err(|e| Error::Other(format!("envelope encryption failed: {e}")));

        // Wrap the DEK under the KMS-held KEK before it's zeroed — the
        // wrapped form is what's actually persisted; the raw DEK never is.
        let wrap_result = self.vault.wrap(&dek).await;
        dek.zeroize();
        let (ciphertext, wrapped_dek) = (ciphertext?, wrap_result?);

        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO secret (id, ciphertext, nonce, wrapped_dek) VALUES ($1, $2, $3, $4)")
            .bind(id)
            .bind(&ciphertext)
            .bind(&nonce_bytes[..])
            .bind(&wrapped_dek)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to store secret: {e}")))?;

        Ok(SecretId::new(id))
    }

    async fn resolve(&self, id: SecretId) -> Result<SecretValue> {
        let row: Option<(Vec<u8>, Vec<u8>, String)> =
            sqlx::query_as("SELECT ciphertext, nonce, wrapped_dek FROM secret WHERE id = $1")
                .bind(id.as_uuid())
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| Error::Other(format!("failed to read secret: {e}")))?;
        let (ciphertext, nonce_bytes, wrapped_dek) = row.ok_or_else(|| Error::NotFound(format!("secret {id}")))?;

        if nonce_bytes.len() != NONCE_LEN {
            return Err(Error::Other(format!("stored secret {id} has a corrupt nonce (expected {NONCE_LEN} bytes, got {})", nonce_bytes.len())));
        }

        let mut dek = self.vault.unwrap(&wrapped_dek).await?;
        let plaintext_result = Aes256Gcm::new_from_slice(&dek)
            .map_err(|e| Error::Other(format!("unwrapped DEK for secret {id} had the wrong length: {e}")))
            .and_then(|cipher| {
                let nonce = Nonce::try_from(nonce_bytes.as_slice()).expect("NONCE_LEN is exactly GCM's standard nonce size");
                cipher
                    .decrypt(&nonce, ciphertext.as_slice())
                    .map_err(|_| Error::Other(format!("envelope decryption failed for secret {id} (ciphertext or nonce corrupted)")))
            });
        // Zero the raw DEK regardless of whether decryption succeeded —
        // it must not outlive this call either way.
        dek.zeroize();
        let plaintext = plaintext_result?;

        self.audit.record_decrypt(id).await;
        Ok(SecretValue::new(plaintext))
    }

    async fn delete_secret(&self, id: SecretId) -> Result<()> {
        let result = sqlx::query("DELETE FROM secret WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to delete secret: {e}")))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("secret {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn vault_config() -> VaultTransitConfig {
        VaultTransitConfig {
            addr: std::env::var("VAULT_ADDR").unwrap_or_else(|_| "http://127.0.0.1:8200".to_string()),
            token: std::env::var("VAULT_TOKEN").unwrap_or_else(|_| "platform-dev-root-token".to_string()),
            key_name: "platform-secrets-kek".to_string(),
        }
    }

    #[derive(Default)]
    struct RecordingAuditSink {
        recorded: Mutex<Vec<SecretId>>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl SecretAuditSink for RecordingAuditSink {
        async fn record_decrypt(&self, id: SecretId) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.recorded.lock().unwrap().push(id);
        }
    }

    async fn store_with_audit() -> (KmsEnvelopeSecretStore, Arc<RecordingAuditSink>) {
        let pool = test_support::ephemeral_db_pool().await;
        let audit = Arc::new(RecordingAuditSink::default());
        let store = KmsEnvelopeSecretStore::new(pool, vault_config(), audit.clone());
        (store, audit)
    }

    /// The core DoD claim, proven by actually round-tripping through a
    /// real Vault dev-mode Transit engine, not by inspecting the code.
    #[tokio::test]
    async fn put_then_resolve_round_trips_the_plaintext_through_real_vault() {
        let (store, _audit) = store_with_audit().await;
        let id = store.put_secret(b"correct horse battery staple").await.unwrap();
        let resolved = store.resolve(id).await.unwrap();
        assert_eq!(resolved.as_bytes(), b"correct horse battery staple");
    }

    /// DoD: "SECRET holds only ciphertext" — a real DB-inspection test,
    /// not an assumption from reading `put_secret`'s implementation.
    /// Checked two ways: the plaintext bytes don't appear anywhere in the
    /// stored row (ciphertext or the wrapped-DEK blob), and the "DEK" that
    /// would be needed to decrypt is never stored at all — only Vault's
    /// own opaque `vault:v1:...` wrapping of it.
    #[tokio::test]
    async fn db_inspection_a_secret_is_stored_only_as_ciphertext_never_plaintext() {
        let (store, _audit) = store_with_audit().await;
        let plaintext = b"do-not-leak-this-marker-fdd3c9a1";
        let id = store.put_secret(plaintext).await.unwrap();

        let row: (Vec<u8>, Vec<u8>, String) = sqlx::query_as("SELECT ciphertext, nonce, wrapped_dek FROM secret WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_one(&store.pool)
            .await
            .unwrap();
        let (ciphertext, _nonce, wrapped_dek) = row;

        assert!(!ciphertext.windows(plaintext.len()).any(|w| w == plaintext), "plaintext marker found verbatim in the stored ciphertext column");
        assert!(!wrapped_dek.as_bytes().windows(plaintext.len()).any(|w| w == plaintext), "plaintext marker found verbatim in the stored wrapped_dek column");
        // Vault's own ciphertext envelope format, not raw/base64 key bytes.
        assert!(wrapped_dek.starts_with("vault:v1:"), "wrapped_dek should be Vault Transit's own ciphertext format, got: {wrapped_dek}");
    }

    /// DoD: "every decrypt emits an AUDIT_EVENT" — proven against a real
    /// sink, exactly once per `resolve` call, not per row read.
    #[tokio::test]
    async fn every_resolve_calls_the_audit_sink_exactly_once() {
        let (store, audit) = store_with_audit().await;
        let id = store.put_secret(b"audited-secret").await.unwrap();
        assert_eq!(audit.calls.load(Ordering::SeqCst), 0, "put_secret must not itself be audited as a decrypt");

        store.resolve(id).await.unwrap();
        assert_eq!(audit.calls.load(Ordering::SeqCst), 1);
        assert_eq!(*audit.recorded.lock().unwrap(), vec![id]);

        store.resolve(id).await.unwrap();
        assert_eq!(audit.calls.load(Ordering::SeqCst), 2, "a second resolve must be audited again, independently");
    }

    #[tokio::test]
    async fn resolving_an_unknown_id_is_not_found_and_is_not_audited() {
        let (store, audit) = store_with_audit().await;
        let unknown = SecretId::new(Uuid::new_v4());
        let err = store.resolve(unknown).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "expected NotFound, got {err:?}");
        assert_eq!(audit.calls.load(Ordering::SeqCst), 0, "a lookup miss decrypted nothing, so nothing should be audited");
    }

    #[tokio::test]
    async fn delete_removes_the_row_and_a_second_resolve_is_not_found() {
        let (store, _audit) = store_with_audit().await;
        let id = store.put_secret(b"to-be-deleted").await.unwrap();
        store.delete_secret(id).await.unwrap();
        let err = store.resolve(id).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "expected NotFound after delete, got {err:?}");
    }

    #[tokio::test]
    async fn deleting_an_unknown_id_is_not_found() {
        let (store, _audit) = store_with_audit().await;
        let unknown = SecretId::new(Uuid::new_v4());
        let err = store.delete_secret(unknown).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    /// Verified by breaking, not just by reading `resolve`'s error path:
    /// a stored ciphertext that's been flipped a byte must fail to
    /// decrypt (GCM's authentication tag catches it) rather than silently
    /// returning corrupted plaintext.
    #[tokio::test]
    async fn tampering_with_the_stored_ciphertext_is_detected_not_silently_decrypted() {
        let (store, _audit) = store_with_audit().await;
        let id = store.put_secret(b"tamper-me").await.unwrap();

        sqlx::query("UPDATE secret SET ciphertext = set_byte(ciphertext, 0, get_byte(ciphertext, 0) # 1) WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&store.pool)
            .await
            .unwrap();

        let err = store.resolve(id).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a decryption failure, got {err:?}");
    }

    /// Two secrets, same plaintext, must not produce the same ciphertext —
    /// pins that both the DEK and the nonce are genuinely fresh per call,
    /// not accidentally reused (which would make GCM's confidentiality
    /// guarantee void).
    #[tokio::test]
    async fn two_secrets_with_identical_plaintext_get_distinct_ciphertext_and_wrapped_dek() {
        let (store, _audit) = store_with_audit().await;
        let id_a = store.put_secret(b"same-plaintext").await.unwrap();
        let id_b = store.put_secret(b"same-plaintext").await.unwrap();

        let row_a: (Vec<u8>, String) = sqlx::query_as("SELECT ciphertext, wrapped_dek FROM secret WHERE id = $1")
            .bind(id_a.as_uuid())
            .fetch_one(&store.pool)
            .await
            .unwrap();
        let row_b: (Vec<u8>, String) = sqlx::query_as("SELECT ciphertext, wrapped_dek FROM secret WHERE id = $1")
            .bind(id_b.as_uuid())
            .fetch_one(&store.pool)
            .await
            .unwrap();

        assert_ne!(row_a.0, row_b.0, "identical plaintext produced identical ciphertext -- the nonce/DEK was reused");
        assert_ne!(row_a.1, row_b.1, "identical plaintext produced identical wrapped DEK -- the DEK was reused");

        // Both still resolve to the same real plaintext independently.
        assert_eq!(store.resolve(id_a).await.unwrap().as_bytes(), b"same-plaintext");
        assert_eq!(store.resolve(id_b).await.unwrap().as_bytes(), b"same-plaintext");
    }
}
