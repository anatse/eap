//! A thin HTTP client for Vault's Transit secrets engine — exactly the two
//! operations [`KmsEnvelopeSecretStore`](crate::KmsEnvelopeSecretStore)
//! needs (wrap/unwrap a data-encryption-key under the KEK Transit holds),
//! not a general-purpose Vault client. Plain `reqwest` against Transit's
//! HTTP API rather than a full `vaultrs`-shaped dependency, matching P1-9's
//! own "minimal surface, not the ecosystem's full default" discipline for
//! `opendal` (`ARCHITECTURE.md` §4.9's own precedent).

use base64::Engine;
use common::{Error, Result};
use serde::Deserialize;

/// Where the dev KMS is and which Transit key is the KEK.
/// `tasks/phase-1-context.md` records the dev-KMS choice (Vault dev-mode
/// Transit — see `docker-compose.yml`'s `vault` service and
/// `scripts/init-vault-transit.sh`); a real deployment's Vault (or a cloud
/// KMS behind a different `SecretStore` impl) supplies its own `addr`/
/// `token`/`key_name` the same shape describes.
#[derive(Debug, Clone)]
pub struct VaultTransitConfig {
    pub addr: String,
    pub token: String,
    pub key_name: String,
}

#[derive(Deserialize)]
struct TransitResponse {
    data: TransitData,
}

#[derive(Deserialize, Default)]
struct TransitData {
    ciphertext: Option<String>,
    plaintext: Option<String>,
}

pub(crate) struct VaultTransitClient {
    http: reqwest::Client,
    cfg: VaultTransitConfig,
}

impl VaultTransitClient {
    pub(crate) fn new(cfg: VaultTransitConfig) -> Self {
        Self { http: reqwest::Client::new(), cfg }
    }

    /// Wraps `dek` (raw key bytes) under Transit's KEK — returns Vault's
    /// own self-describing ciphertext string (`vault:v1:...`, versioned so
    /// a future KEK rotation doesn't invalidate already-wrapped DEKs).
    /// Connection-level failure (Transit unreachable) is [`Error::Unavailable`];
    /// a reachable-but-erroring response is [`Error::Other`] — the same
    /// distinction `crates/auth`'s `pat::verify` draws (Finding 2, 2026-07-30
    /// review), kept here on principle even though nothing yet builds a
    /// stale-answer fallback on top of `SecretStore`.
    pub(crate) async fn wrap(&self, dek: &[u8]) -> Result<String> {
        let url = format!("{}/v1/transit/encrypt/{}", self.cfg.addr, self.cfg.key_name);
        let body = serde_json::json!({ "plaintext": base64_encode(dek) });
        let resp = self
            .http
            .post(&url)
            .header("X-Vault-Token", &self.cfg.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| Error::Unavailable(format!("vault transit encrypt unreachable: {e}")))?;
        let resp = check_status(resp).await?;
        let parsed: TransitResponse = resp
            .json()
            .await
            .map_err(|e| Error::Other(format!("vault transit encrypt: malformed response: {e}")))?;
        parsed.data.ciphertext.ok_or_else(|| Error::Other("vault transit encrypt: response had no ciphertext".to_string()))
    }

    /// Unwraps a previously-wrapped DEK. The plaintext bytes returned are
    /// the raw DEK — callers must zero them (`zeroize`) once the
    /// envelope-decrypt that needs them is done.
    pub(crate) async fn unwrap(&self, wrapped: &str) -> Result<Vec<u8>> {
        let url = format!("{}/v1/transit/decrypt/{}", self.cfg.addr, self.cfg.key_name);
        let body = serde_json::json!({ "ciphertext": wrapped });
        let resp = self
            .http
            .post(&url)
            .header("X-Vault-Token", &self.cfg.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| Error::Unavailable(format!("vault transit decrypt unreachable: {e}")))?;
        let resp = check_status(resp).await?;
        let parsed: TransitResponse = resp
            .json()
            .await
            .map_err(|e| Error::Other(format!("vault transit decrypt: malformed response: {e}")))?;
        let b64 = parsed.data.plaintext.ok_or_else(|| Error::Other("vault transit decrypt: response had no plaintext".to_string()))?;
        base64_decode(&b64)
    }
}

async fn check_status(resp: reqwest::Response) -> Result<reqwest::Response> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    Err(Error::Other(format!("vault transit request failed: {status}: {body}")))
}

fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn base64_decode(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s).map_err(|e| Error::Other(format!("invalid base64 from vault: {e}")))
}
