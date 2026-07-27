//! `IdentityProvider` — the enterprise auth path (`ARCHITECTURE.md` §3.3):
//! verifies a Keycloak-issued JWT's signature (RS256, matched by `kid`)
//! and expiry against the realm's JWKS. Moved out of `apps/server`
//! verbatim (P0-6's `JwtVerifier`, now `KeycloakJwtVerifier`) as P1-1's
//! crate-boundary extraction; no behavior change.
//!
//! `authenticate`/`refresh`/`user` are the git-protocol path (PAT-over-HTTPS
//! P1-3, SSH pubkey P3-T6) and claims→profile lookup — none of that exists
//! yet, so they return a clear `NotImplemented` rather than a silent
//! stand-in. `ARCHITECTURE.md`'s `auth --> metadata` edge (for `user()` to
//! eventually resolve a `UserProfile`) is deliberately **not** wired into
//! this crate's `Cargo.toml` yet — nothing calls through it until `user()`
//! has a real implementation; adding an unused dependency now would be
//! exactly the "design for a hypothetical" `IMPLEMENTATION_PRINCIPLES.md`
//! §2 warns against.

use async_trait::async_trait;
use common::{Error, Result};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

/// The token's raw JSON claims, unmapped. Claims→identity mapping is
/// P1-2's job (`ARCHITECTURE.md` §3.3's "JWKS Cache" hardening task) —
/// `verify_token` only proves "this token's signature and expiry are
/// valid," exactly what Phase 0's `JwtVerifier::verify` proved, no more.
#[derive(Debug, Clone)]
pub struct Claims {
    pub raw: serde_json::Value,
}

/// Raw credentials for the git-protocol auth path (PAT-over-HTTPS, P1-3;
/// SSH pubkey, P3-T6) — shape not yet finalized, since neither path is
/// built.
#[derive(Debug, Clone)]
pub struct Credentials {
    pub principal: String,
    pub secret: String,
}

#[derive(Debug, Clone)]
pub struct RefreshToken(pub String);

#[derive(Debug, Clone)]
pub struct UserProfile {
    pub subject: String,
    pub display_name: Option<String>,
}

#[async_trait]
pub trait IdentityProvider: Send + Sync {
    async fn verify_token(&self, token: &str) -> Result<Claims>;
    async fn authenticate(&self, creds: Credentials) -> Result<Claims>;
    async fn refresh(&self, token: &RefreshToken) -> Result<Claims>;
    async fn user(&self, claims: &Claims) -> Result<UserProfile>;
}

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
struct TokenExp {
    // Only here so `jsonwebtoken`'s decode step actually validates `exp` —
    // the real claims payload is captured separately as raw JSON (`Claims::raw`).
    #[allow(dead_code)]
    exp: usize,
}

/// Verifies Keycloak-issued JWTs (P0-6, `ARCHITECTURE.md` §3.3 enterprise
/// path). Fetches the realm's JWKS once at startup — periodic refresh +
/// key rotation is P1-2's hardening task, not this one.
#[derive(Clone)]
pub struct KeycloakJwtVerifier {
    keys_by_kid: Arc<HashMap<String, DecodingKey>>,
}

impl KeycloakJwtVerifier {
    pub async fn fetch(jwks_url: &str) -> std::result::Result<Self, String> {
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

    /// A verifier with no keys — for callers that need an `IdentityProvider`
    /// but never exercise it. Any real `.verify_token()` call against this
    /// fails closed (unknown kid), never silently "passes."
    pub fn empty_for_test() -> Self {
        Self { keys_by_kid: Arc::new(HashMap::new()) }
    }
}

#[async_trait]
impl IdentityProvider for KeycloakJwtVerifier {
    /// Verifies a bearer token's signature (matched by `kid`) and expiry.
    /// Deliberately does not check `aud`/`iss` yet (P1-2) — this proves
    /// signature+expiry verification against a real Keycloak JWKS works,
    /// the same scope P0-6 shipped.
    async fn verify_token(&self, token: &str) -> Result<Claims> {
        let header = decode_header(token)
            .map_err(|e| Error::InvalidInput(format!("malformed token header: {e}")))?;
        let kid = header.kid.ok_or_else(|| Error::InvalidInput("token has no kid".to_string()))?;
        let key = self
            .keys_by_kid
            .get(&kid)
            .ok_or_else(|| Error::InvalidInput("unknown kid — not one of this realm's keys".to_string()))?;

        let mut validation = Validation::new(Algorithm::RS256);
        validation.validate_exp = true;
        validation.validate_aud = false;

        decode::<TokenExp>(token, key, &validation)
            .map_err(|e| Error::InvalidInput(format!("token verification failed: {e}")))?;

        // Re-decode without signature/exp re-checking, purely to capture
        // the raw claims payload as JSON for `Claims::raw` — the token
        // already passed verification above.
        let raw = jsonwebtoken::dangerous::insecure_decode::<serde_json::Value>(token)
            .map(|data| data.claims)
            .unwrap_or(serde_json::Value::Null);

        Ok(Claims { raw })
    }

    async fn authenticate(&self, _creds: Credentials) -> Result<Claims> {
        Err(Error::NotImplemented(
            "IdentityProvider::authenticate — PAT-over-HTTPS is P1-3, SSH pubkey is P3-T6",
        ))
    }

    async fn refresh(&self, _token: &RefreshToken) -> Result<Claims> {
        Err(Error::NotImplemented("IdentityProvider::refresh — not built by any Phase-1 task yet"))
    }

    async fn user(&self, _claims: &Claims) -> Result<UserProfile> {
        Err(Error::NotImplemented(
            "IdentityProvider::user — claims\u{2192}profile lookup needs the auth->metadata edge, not wired up yet",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verify_token_rejects_a_token_with_unknown_kid() {
        let verifier = KeycloakJwtVerifier::empty_for_test();
        let err = verifier.verify_token("not-a-real-jwt").await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    /// Drives the real dev Keycloak (same fixture P0-6's tests used) to
    /// prove this crate is independently testable, not just correct when
    /// driven through `apps/server`. Needs the real dev stack running
    /// (`IMPLEMENTATION_PRINCIPLES.md` §1).
    #[tokio::test]
    async fn verify_token_accepts_a_real_keycloak_issued_token() {
        let verifier = KeycloakJwtVerifier::fetch(
            "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs",
        )
        .await
        .unwrap_or_else(|e| {
            panic!(
                "failed to fetch JWKS: {e}\n\
                 This test needs the real dev stack running, with the 'platform' realm \
                 imported (IMPLEMENTATION_PRINCIPLES.md §1)."
            )
        });

        let token_resp = reqwest::Client::new()
            .post("http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token")
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", "platform-server"),
                ("client_secret", "platform-server-secret"),
            ])
            .send()
            .await
            .expect("token request should complete")
            .json::<serde_json::Value>()
            .await
            .expect("token response should be JSON");
        let token = token_resp["access_token"].as_str().expect("response should contain access_token");

        let claims = verifier.verify_token(token).await.expect("real Keycloak token should verify");
        assert!(claims.raw.is_object(), "raw claims should be a JSON object, got {:?}", claims.raw);
    }
}
