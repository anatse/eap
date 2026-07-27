//! Verifies Keycloak-issued JWTs (P0-6) — the enterprise auth path,
//! `ARCHITECTURE.md` §3.3. Minimal on purpose: fetches the realm's JWKS
//! once at startup and checks signature + expiry. Full claims -> identity
//! mapping, JWKS auto-refresh/rotation, and the git-protocol paths
//! (PAT/SSH self-issued JWTs) are Phase 1, not this spike.

use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
struct Jwk {
    kid: String,
    kty: String,
    n: String,
    e: String,
}

#[derive(Debug, Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Debug, Deserialize)]
struct Claims {
    // Phase 0 doesn't map claims to an identity yet — this is only here
    // so `exp` is actually validated by `jsonwebtoken`'s decode step.
    #[allow(dead_code)]
    exp: usize,
}

#[derive(Clone)]
pub struct JwtVerifier {
    keys_by_kid: Arc<HashMap<String, DecodingKey>>,
}

impl JwtVerifier {
    /// Fetches the JWKS once at startup. Realistic for a short-lived key
    /// set in a dev realm; production wants periodic refresh + rotation
    /// handling (`ARCHITECTURE.md` §3.3's "JWKS Cache") — not built here.
    pub async fn fetch(jwks_url: &str) -> Result<Self, String> {
        let jwks: Jwks = reqwest::get(jwks_url)
            .await
            .map_err(|e| format!("failed to fetch JWKS from {jwks_url}: {e}"))?
            .json()
            .await
            .map_err(|e| format!("failed to parse JWKS response: {e}"))?;

        let mut keys = HashMap::new();
        for jwk in jwks.keys {
            // The realm's JWKS also contains an RSA-OAEP *encryption* key
            // alongside the RS256 *signing* key (confirmed by inspecting
            // the real response, not assumed) — harmless to index both by
            // kid, since verification always looks up the exact kid the
            // JWT header names, never guesses which key to try.
            if jwk.kty != "RSA" {
                continue;
            }
            let key = DecodingKey::from_rsa_components(&jwk.n, &jwk.e)
                .map_err(|e| format!("invalid RSA JWK (kid={}): {e}", jwk.kid))?;
            keys.insert(jwk.kid, key);
        }

        if keys.is_empty() {
            return Err(format!("no usable RSA keys found in JWKS at {jwks_url}"));
        }

        Ok(Self { keys_by_kid: Arc::new(keys) })
    }

    /// Verifies a bearer token's signature (matched by `kid`) and expiry.
    /// Deliberately does not check `aud`/`iss` yet, or map claims to an
    /// identity — that's Phase 1 (`ARCHITECTURE.md` §3.3); this proves
    /// signature+expiry verification against a real Keycloak JWKS works.
    pub fn verify(&self, token: &str) -> Result<(), String> {
        let header = decode_header(token).map_err(|e| format!("malformed token header: {e}"))?;
        let kid = header.kid.ok_or("token has no kid")?;
        let key = self.keys_by_kid.get(&kid).ok_or("unknown kid — not one of this realm's keys")?;

        let mut validation = Validation::new(Algorithm::RS256);
        validation.validate_exp = true;
        validation.validate_aud = false;

        decode::<Claims>(token, key, &validation)
            .map(|_| ())
            .map_err(|e| format!("token verification failed: {e}"))
    }
}

#[cfg(test)]
impl JwtVerifier {
    /// A verifier with no keys — for tests that need an `AppState` but
    /// never exercise the auth-gated git HTTP route (e.g. `/healthz`), so
    /// they don't pick up a live-Keycloak dependency they don't actually
    /// need. Any real `.verify()` call against this fails closed (unknown
    /// kid), never silently "passes."
    pub(crate) fn empty_for_test() -> Self {
        Self { keys_by_kid: Arc::new(HashMap::new()) }
    }
}
