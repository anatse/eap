//! `SecretStore` — never plaintext in Postgres (`ARCHITECTURE.md` §4.10).
//! Trait carved out in P1-1 alongside the other four target trait crates;
//! unlike them, there is **no Phase-0 implementation to move** — nothing
//! in Phase 0 touched secrets at all, so this crate is only the shape,
//! pinned ahead of P1-11, which lands the first real implementation
//! (KMS-envelope: a KMS-held key-encryption-key wraps per-secret
//! data-encryption-keys; Postgres stores only `{ciphertext, dek_id,
//! nonce}`).

use async_trait::async_trait;
use common::{Result, SecretId};

/// A resolved secret's plaintext, held only for the duration of the
/// caller's operation. `P1-11`'s real implementation is expected to zero
/// this on drop (the `zeroize` crate) — not done here since there is no
/// real plaintext to protect yet, only the shape.
pub struct SecretValue(Vec<u8>);

impl SecretValue {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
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
    /// capability — an `AUDIT_EVENT` per resolve, not per read of the
    /// ciphertext row (§4.10) — the audit emission is P1-11's job, since
    /// there's no real decrypt path yet to audit.
    async fn resolve(&self, id: SecretId) -> Result<SecretValue>;

    async fn delete_secret(&self, id: SecretId) -> Result<()>;
}
