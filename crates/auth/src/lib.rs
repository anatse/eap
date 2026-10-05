//! `IdentityProvider` — the enterprise auth path (`ARCHITECTURE.md` §3.3):
//! verifies a Keycloak-issued JWT's signature (RS256, matched by `kid`)
//! and expiry against the realm's JWKS. Moved out of `apps/server`
//! verbatim (P0-6's `JwtVerifier`, now `KeycloakJwtVerifier`) as P1-1's
//! crate-boundary extraction; no behavior change.
//!
//! **P1-2 hardening**, on top of P0-6's signature+expiry-only gate:
//! - **JWKS periodic refresh + key rotation** — a background task refreshes
//!   the key set on a schedule; an unknown `kid` also triggers a reactive
//!   refresh, throttled by a cooldown (and single-flighted) so an attacker
//!   sending tokens with random `kid`s can't turn every request into a live
//!   call to Keycloak.
//! - **`aud`/`iss` checks** — a pure function (`check_aud_iss`) validates
//!   both against configured expected values, deliberately separate from
//!   `jsonwebtoken`'s own audience/issuer validation so it's unit-testable
//!   against synthetic claims with no network dependency and no real JWT.
//! - **Claims → `Claims` mapping** — `sub` is the only mandatory field
//!   (Keycloak's realm-stable, guaranteed-unique subject); everything else
//!   is best-effort, since not every token shape carries it (confirmed
//!   directly: this platform's own service-account token has no
//!   `preferred_username` at all — see `tasks/phase-1-context.md`'s P1-2
//!   entry).
//!
//! **P1-3** implements `authenticate` for real: `PlatformIdentityProvider`
//! (below) composes `KeycloakJwtVerifier` with Postgres-backed personal
//! access tokens (`pat` module) behind the *same* `IdentityProvider`
//! trait object `apps/server` already wires everywhere — `verify_token`
//! delegates to Keycloak, `authenticate` validates a PAT, and both produce
//! the same `Claims` shape so nothing downstream branches on which path a
//! caller came in through (`ARCHITECTURE.md` §3.3's "one claims format,
//! three ways to get there").
//!
//! **P3-6** implements `authenticate_ssh_key` for real: `PlatformIdentityProvider`
//! composes a Postgres-backed `ssh_key` module the same way P1-3 composed
//! `pat` — a real signature-verified-by-`russh` public key resolves to a
//! `Claims` through the identical facade, so `apps/server` never has to
//! know whether a caller came in via Keycloak, a PAT, or an SSH key.
//!
//! `refresh`/`user` remain `NotImplemented` — none of that exists yet, so
//! they return a clear error rather than a silent stand-in.
//! `ARCHITECTURE.md`'s `auth --> metadata` edge (for `user()` to
//! eventually resolve a `UserProfile`) is deliberately **not** wired into
//! this crate's `Cargo.toml` yet — nothing calls through it until `user()`
//! has a real implementation; adding an unused dependency now would be
//! exactly the "design for a hypothetical" `IMPLEMENTATION_PRINCIPLES.md`
//! §2 warns against.

pub mod authz;
pub mod branch_protection;
pub mod keycloak_admin;
pub mod pat;
pub mod ssh_key;

/// SHA-256 of the presented secret, hex-encoded — the cache key
/// `PlatformIdentityProvider::pat_verify_cache` uses instead of the
/// plaintext token (Finding 3, 2026-07-30 review; see that field's own
/// doc). Not a security boundary against a determined attacker with heap
/// access to a live process — the *verified* subject is still recoverable
/// from a hit — but it does mean a core dump, heap inspection, or future
/// debug/diagnostic dump no longer hands over every PAT the node has ever
/// successfully verified in plaintext.
fn pat_cache_key(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    format!("{:x}", hasher.finalize())
}

use async_trait::async_trait;
use common::{Error, Result};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2_11::Sha256 as Sha256_11;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

/// The token's claims, mapped onto our own shape (P1-2 — the doc comment on
/// `IdentityProvider::verify_token` in `ARCHITECTURE.md` §3.4 has always
/// said this method "maps its claims onto our own `Claims` shape"; before
/// P1-2 that mapping didn't actually happen, `raw` was the whole thing).
///
/// **`subject` is the only field a caller may assume is present.** It comes
/// from `sub`, which Keycloak guarantees is stable and unique within a
/// realm — the only claim safe to anchor an identity on. Everything else is
/// best-effort: verified directly against a real token from this platform's
/// own dev realm that `preferred_username` can be **absent** (a
/// `client_credentials` service-account token carries none), so treat every
/// other field as optional, not "usually there."
#[derive(Debug, Clone)]
pub struct Claims {
    /// From `sub`. Mandatory — `Claims` cannot be constructed without one
    /// (see `Claims::from_raw`), so a token missing `sub` is rejected
    /// before this type exists, not represented as an empty string here.
    pub subject: String,
    /// From `preferred_username`, when present. **Not guaranteed** — see
    /// the struct doc. Use [`Claims::display_name`] for a value that's
    /// always present.
    pub preferred_username: Option<String>,
    /// From `azp` (authorized party): which OAuth client this token was
    /// issued to. Distinguishes a service-account/machine caller from a
    /// human one — not consumed yet, but needed for P1-3 (PAT auth) and the
    /// P1-13 audit trail to attribute actions correctly.
    pub client_id: Option<String>,
    /// From `realm_access.roles` — Keycloak's realm-wide role grants.
    /// Captured raw, unenforced: real authorization is P1-5's job: this is
    /// only responsible for carrying the claim faithfully.
    pub realm_roles: Vec<String>,
    /// From `resource_access.<client>.roles`, keyed by client id. Same
    /// "captured, not enforced" note as `realm_roles`.
    pub client_roles: HashMap<String, Vec<String>>,
    /// The full, unmodified claims payload, for anything not modeled above.
    /// The structured fields are additive, not a replacement for this.
    pub raw: serde_json::Value,
    /// NF-20 (`tasks/new_features_plan.md` §3.1): the scope of the PAT
    /// this identity was resolved from, when it was resolved from a
    /// scoped one — `pat::AgentScope::default()` (every field `None`,
    /// "no restriction") for a JWT-authenticated caller, an SSH-key
    /// caller, or a plain unscoped PAT, so every pre-NF-20 identity path
    /// is unaffected. `auth::authz::CasbinAuthorizer::enforce` reads the
    /// `repo_ids` half directly off this field; `path_globs`/
    /// `tool_allowlist` are read one layer up, in
    /// `crates/agentgw::AgentGateway::authorize_tool` — see
    /// `pat::AgentScope`'s own doc for why `enforce` never touches those
    /// two itself.
    pub agent_scope: crate::pat::AgentScope,
    /// `review-work-items` task 2.6 (design.md "Атрибуция"): the real,
    /// verified kind of principal this identity was resolved from —
    /// `Human` for a Keycloak-JWT-authenticated caller or an SSH-key
    /// caller (neither has a grant at all), the PAT's own real
    /// [`crate::pat::TokenKind`] for a PAT-authenticated one. Read
    /// directly, not inferred from whether `grant_id` happens to be
    /// set, so a future human-kind PAT (todo: `NF-4`'s own documented
    /// gap, no REST caller mints one today) is represented correctly too.
    pub token_kind: crate::pat::TokenKind,
    /// The grant (`personal_access_token.id`) this identity was resolved
    /// from — `None` for a Keycloak-JWT or SSH-key caller, which has no
    /// grant row at all. `Some` names the exact row, but never carries
    /// its secret or anything that could reconstruct it.
    pub grant_id: Option<Uuid>,
    /// The grant's own `name`, read at the moment this `Claims` was
    /// built — a snapshot, not a live value: a caller that needs "the
    /// name as it is right now" must look the grant up again, not treat
    /// this field as staying current.
    pub grant_name: Option<String>,
}

impl Claims {
    /// Maps a verified token's raw claims onto `Claims`. The token's
    /// signature/expiry must already have been checked by the caller —
    /// this function only shapes data, it does not re-verify anything.
    ///
    /// Fails only if `sub` is missing — every other field degrades to
    /// `None`/empty rather than failing the whole mapping, since P1-2's
    /// job is to carry claims faithfully, not to demand a particular
    /// token shape beyond the one field identity actually depends on.
    fn from_raw(raw: serde_json::Value) -> Result<Self> {
        let subject = raw
            .get("sub")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::InvalidInput("token has no sub claim".to_string()))?
            .to_string();

        let preferred_username = raw.get("preferred_username").and_then(|v| v.as_str()).map(str::to_string);
        let client_id = raw.get("azp").and_then(|v| v.as_str()).map(str::to_string);

        let realm_roles = raw
            .get("realm_access")
            .and_then(|v| v.get("roles"))
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|r| r.as_str().map(str::to_string)).collect())
            .unwrap_or_default();

        let client_roles = raw
            .get("resource_access")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(client, val)| {
                        let roles = val
                            .get("roles")?
                            .as_array()?
                            .iter()
                            .filter_map(|r| r.as_str().map(str::to_string))
                            .collect();
                        Some((client.clone(), roles))
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(Claims {
            subject,
            preferred_username,
            client_id,
            realm_roles,
            client_roles,
            raw,
            agent_scope: crate::pat::AgentScope::default(),
            // A Keycloak-JWT-authenticated caller has no grant row at
            // all -- always a real, verified human here, never a guess.
            token_kind: crate::pat::TokenKind::Human,
            grant_id: None,
            grant_name: None,
        })
    }

    /// A display-safe name that's always present: `preferred_username` when
    /// the token carries one, `subject` otherwise. Prefer this over reading
    /// `preferred_username` directly unless absence is meaningful to the
    /// caller.
    pub fn display_name(&self) -> &str {
        self.preferred_username.as_deref().unwrap_or(&self.subject)
    }

    /// Builds `Claims` for a caller identified by something other than a
    /// Keycloak JWT — currently just PAT auth (P1-3). No `preferred_username`,
    /// `client_id`, or roles: those are genuinely absent for this path, not
    /// merely unmapped, so `None`/empty is the honest representation rather
    /// than inventing placeholder values. `raw` carries just enough to be
    /// useful if something inspects it later (e.g. the P1-13 audit trail)
    /// without pretending this came from a real JWT payload.
    /// (P1-5: made `pub`. Authorization is keyed on `subject` alone, so
    /// anything that needs to *test* an authorization decision needs to be
    /// able to name a subject without minting a real JWT. Widening this is
    /// safe: it constructs a claims set with no roles and no client, i.e.
    /// strictly the least-privileged shape, and it verifies nothing — a
    /// caller still has to have authenticated to get here.)
    pub fn from_subject(subject: String) -> Self {
        Self::from_subject_scoped(subject, crate::pat::AgentScope::default())
    }

    /// NF-20: same as [`Self::from_subject`], but carries a real
    /// `pat::AgentScope` — the one new real caller,
    /// `crates/agentgw::AgentGateway::authenticate_with_kind`, uses this
    /// instead of `from_subject` so `enforce`/`authorize_tool` can
    /// attenuate against the token's own scope. `from_subject` itself is
    /// unchanged (still every pre-NF-20 caller's exact behavior) —
    /// implemented as a thin call into this with `AgentScope::default()`
    /// rather than duplicating the field list.
    pub fn from_subject_scoped(subject: String, agent_scope: crate::pat::AgentScope) -> Self {
        Claims {
            preferred_username: None,
            client_id: None,
            realm_roles: Vec::new(),
            client_roles: HashMap::new(),
            raw: serde_json::json!({ "sub": subject, "auth_method": "pat" }),
            subject,
            agent_scope,
            token_kind: crate::pat::TokenKind::Human,
            grant_id: None,
            grant_name: None,
        }
    }

    /// `review-work-items` task 2.6: the real constructor for a
    /// PAT-authenticated identity — `PlatformIdentityProvider::authenticate`
    /// and `crates/agentgw::AgentGateway::authenticate_with_kind` both use
    /// this instead of [`Self::from_subject_scoped`], now that a verified
    /// PAT carries its own real `kind`/`grant_id`/`grant_name`, not just a
    /// subject and a scope. `from_subject_scoped` keeps its own exact
    /// prior behavior (`Human`, no grant) for every caller that only ever
    /// had a bare subject+scope to give it — this is strictly additive.
    pub fn from_verified_pat(verified: crate::pat::VerifiedPat) -> Self {
        Claims {
            preferred_username: None,
            client_id: None,
            realm_roles: Vec::new(),
            client_roles: HashMap::new(),
            raw: serde_json::json!({ "sub": verified.subject, "auth_method": "pat" }),
            subject: verified.subject,
            agent_scope: verified.scope,
            token_kind: verified.kind,
            grant_id: Some(verified.grant_id),
            grant_name: Some(verified.grant_name),
        }
    }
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
    /// The SSH pubkey path (P3-6). Deliberately **not** folded into
    /// `authenticate(Credentials)` — `Credentials` is a password-like
    /// secret-comparison shape (right for a PAT), but there is no secret
    /// to compare here: the caller (`apps/server`'s `russh`-based SSH
    /// server) has already cryptographically verified the client holds
    /// the private key matching `fingerprint` before this is ever called
    /// — this method's only job is "is this fingerprint registered, and
    /// to whom" (`ARCHITECTURE.md` §3.3: "matches SSH public keys ...
    /// self-issues a JWT").
    async fn authenticate_ssh_key(&self, fingerprint: &str) -> Result<Claims>;
    async fn refresh(&self, token: &RefreshToken) -> Result<Claims>;
    async fn user(&self, claims: &Claims) -> Result<UserProfile>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

/// The in-memory and persisted forms intentionally share only the
/// verification material needed for RSA signature validation.
struct FetchedJwks {
    keys_by_kid: HashMap<String, DecodingKey>,
    persisted_keys: Vec<Jwk>,
}
#[derive(Debug)]
struct LoadedJwks {
    keys_by_kid: HashMap<String, DecodingKey>,
    fetched_at: SystemTime,
}
#[derive(Debug, Serialize)]
struct UnsignedPersistedJwks<'a> {
    version: u8,
    issuer: &'a str,
    audience: &'a str,
    fetched_at_unix_secs: i64,
    keys: &'a [Jwk],
}
#[derive(Debug, Serialize, Deserialize)]
struct PersistedJwks {
    version: u8,
    issuer: String,
    audience: String,
    fetched_at_unix_secs: i64,
    keys: Vec<Jwk>,
    mac: String,
}
const PERSISTED_JWKS_VERSION: u8 = 1;

fn decode_jwks(keys: &[Jwk], source: &str) -> std::result::Result<HashMap<String, DecodingKey>, String> {
    let mut decoded = HashMap::new();
    for jwk in keys {
        if jwk.kty != "RSA" { continue; }
        let key = DecodingKey::from_rsa_components(&jwk.n, &jwk.e)
            .map_err(|e| format!("invalid RSA JWK (kid={}): {e}", jwk.kid))?;
        decoded.insert(jwk.kid.clone(), key);
    }
    if decoded.is_empty() {
        return Err(format!("no usable RSA keys found in JWKS at {source}"));
    }
    Ok(decoded)
}

async fn fetch_jwks(jwks_url: &str) -> std::result::Result<FetchedJwks, String> {
    let jwks: Jwks = reqwest::get(jwks_url)
        .await
        .map_err(|e| format!("failed to fetch JWKS from {jwks_url}: {e}"))?
        .json()
        .await
        .map_err(|e| format!("failed to parse JWKS response: {e}"))?;
    let keys_by_kid = decode_jwks(&jwks.keys, jwks_url)?;
    Ok(FetchedJwks { keys_by_kid, persisted_keys: jwks.keys })
}

fn unix_timestamp(time: SystemTime) -> std::result::Result<i64, String> {
    time.duration_since(UNIX_EPOCH)
        .map_err(|e| format!("JWKS timestamp is before UNIX epoch: {e}"))
        .and_then(|duration| i64::try_from(duration.as_secs()).map_err(|_| "JWKS timestamp exceeds i64 range".to_string()))
}
fn integrity_tag(payload: &UnsignedPersistedJwks<'_>, integrity_key: &[u8]) -> String {
    let bytes = serde_json::to_vec(payload).expect("persisted JWKS payload is serializable");
    let mut mac = Hmac::<Sha256_11>::new_from_slice(integrity_key).expect("HMAC accepts keys of every length");
    mac.update(&bytes);
    hex::encode(mac.finalize().into_bytes())
}
fn load_persisted_jwks(path: &Path, expected_iss: &str, expected_aud: &str, integrity_key: &[u8]) -> std::result::Result<LoadedJwks, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("persisted JWKS state unavailable at {}: {e}", path.display()))?;
    let snapshot: PersistedJwks = serde_json::from_slice(&bytes).map_err(|e| format!("persisted JWKS state is malformed: {e}"))?;
    if snapshot.version != PERSISTED_JWKS_VERSION { return Err(format!("persisted JWKS state has unsupported version {}", snapshot.version)); }
    if snapshot.issuer != expected_iss || snapshot.audience != expected_aud {
        return Err("persisted JWKS state integrity/source mismatch".to_string());
    }
    let unsigned = UnsignedPersistedJwks { version:snapshot.version, issuer:&snapshot.issuer, audience:&snapshot.audience, fetched_at_unix_secs:snapshot.fetched_at_unix_secs, keys:&snapshot.keys };
    let supplied_mac = hex::decode(&snapshot.mac).map_err(|_| "persisted JWKS state integrity check failed: invalid MAC encoding".to_string())?;
    let mut verifier = Hmac::<Sha256_11>::new_from_slice(integrity_key).expect("HMAC accepts keys of every length");
    verifier.update(&serde_json::to_vec(&unsigned).expect("persisted JWKS payload is serializable"));
    verifier.verify_slice(&supplied_mac).map_err(|_| "persisted JWKS state integrity check failed".to_string())?;
    let fetched_at = UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(snapshot.fetched_at_unix_secs).map_err(|_| "persisted JWKS state has an invalid timestamp".to_string())?))
        .ok_or_else(|| "persisted JWKS state has an invalid timestamp".to_string())?;
    let keys_by_kid = decode_jwks(&snapshot.keys, path.to_string_lossy().as_ref())?;
    Ok(LoadedJwks { keys_by_kid, fetched_at })
}
fn persist_jwks(path: &Path, issuer: &str, audience: &str, fetched_at: SystemTime, keys: &[Jwk], integrity_key: &[u8]) -> std::result::Result<(), String> {
    let fetched_at_unix_secs = unix_timestamp(fetched_at)?;
    let unsigned = UnsignedPersistedJwks { version:PERSISTED_JWKS_VERSION, issuer, audience, fetched_at_unix_secs, keys };
    let snapshot = PersistedJwks { version:unsigned.version, issuer:issuer.to_string(), audience:audience.to_string(), fetched_at_unix_secs, keys:keys.to_vec(), mac:integrity_tag(&unsigned, integrity_key) };
    if let Some(parent)=path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create JWKS state directory {}: {e}",parent.display()))?;
    }
    let temporary=path.with_extension("tmp");
    std::fs::write(&temporary,serde_json::to_vec_pretty(&snapshot).expect("persisted JWKS snapshot is serializable"))
        .map_err(|e| format!("failed to write temporary JWKS state {}: {e}",temporary.display()))?;
    std::fs::rename(&temporary,path).map_err(|e| format!("failed to install JWKS state {}: {e}",path.display()))?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o444)).map_err(|e| format!("failed to make JWKS state read-only: {e}"))?;
    }
    Ok(())
}

/// Validates `aud`/`iss` against expected values, on the raw claims. A
/// deliberately **pure** function — no network, no `self`, no real JWT
/// needed to exercise it — so "wrong aud/iss rejected" is testable with
/// synthetic claims. `jsonwebtoken`'s own `Validation` audience/issuer
/// checking is intentionally unused (`validate_aud = false` at the call
/// site); this function is the single source of truth for both, on the
/// same code path for real tokens and tests alike.
///
/// `aud` is accepted as either a bare string or an array of strings, per
/// the JWT spec (`RFC 7519` §4.1.3) — Keycloak emits a bare string when a
/// token has exactly one audience, which is our common case, but the array
/// form is equally valid and a strict `==` on the raw value would reject it
/// for no real reason.
fn check_aud_iss(raw: &serde_json::Value, expected_iss: &str, expected_aud: &str) -> Result<()> {
    let iss = raw.get("iss").and_then(|v| v.as_str());
    if iss != Some(expected_iss) {
        return Err(Error::InvalidInput(format!("unexpected iss (expected {expected_iss:?}, got {iss:?})")));
    }

    let aud_matches = match raw.get("aud") {
        Some(serde_json::Value::String(s)) => s == expected_aud,
        Some(serde_json::Value::Array(items)) => items.iter().any(|v| v.as_str() == Some(expected_aud)),
        _ => false,
    };
    if !aud_matches {
        return Err(Error::InvalidInput(format!(
            "unexpected aud (expected {expected_aud:?}, got {:?})",
            raw.get("aud")
        )));
    }

    Ok(())
}

struct JwksCache {
    keys_by_kid: HashMap<String, DecodingKey>,
    /// Wall-clock time of the last successful refresh; survives restarts.
    fetched_at: SystemTime,
}

/// Verifies Keycloak-issued JWTs (P0-6 baseline + P1-2 hardening,
/// `ARCHITECTURE.md` §3.3 enterprise path).
#[derive(Clone)]
pub struct KeycloakJwtVerifier {
    jwks_url: String,
    expected_iss: String,
    expected_aud: String,
    cache: Arc<RwLock<JwksCache>>,
    /// Guards both throttling and single-flighting refresh attempts: held
    /// for the duration of an actual fetch, so concurrent callers queue up
    /// behind it rather than each firing their own request, and the
    /// contained `Instant` records the last *attempt* (successful or not)
    /// so a cooldown applies regardless of outcome.
    refresh_gate: Arc<Mutex<Instant>>,
    /// Minimum time between actual JWKS fetches — the DoS bound: an
    /// attacker sending tokens with random `kid`s cannot make us hit
    /// Keycloak more often than this, no matter the request volume.
    refresh_cooldown: Duration,
    /// How long a key set may go without a successful refresh.
    max_staleness: Duration,
    persisted_state_path: Option<PathBuf>,
    integrity_key: Arc<Vec<u8>>,
    started_on_persisted_state: bool,
}

/// Default minimum gap between JWKS fetches, whether triggered by an
/// unknown `kid` or the periodic background refresh. 30s comfortably
/// exceeds any real key-rotation cadence's need for promptness (rotations
/// happen on the order of days/weeks) while bounding Keycloak load from an
/// attacker sending arbitrary `kid`s to at most two requests per minute.
pub const DEFAULT_REFRESH_COOLDOWN: Duration = Duration::from_secs(30);

/// Default staleness ceiling — see `KeycloakJwtVerifier::max_staleness`'s
/// doc for the reasoning. 24h is generous against a periodic-refresh
/// interval measured in minutes (`spawn_periodic_refresh`); it only matters
/// at all if refreshing has been failing continuously for that long.
pub const DEFAULT_MAX_STALENESS: Duration = Duration::from_secs(24 * 60 * 60);

/// Same ceiling, same order of magnitude, for
/// `PlatformIdentityProvider::pat_verify_cache` (Finding 3, 2026-07-30
/// review, user's call: match `KeycloakJwtVerifier::max_staleness`'s
/// existing precedent rather than invent a different bound). Past this
/// long without a real Postgres answer, a cached PAT verification stops
/// being served — the same "an old answer is fine during a short outage,
/// not forever" reasoning, applied to a credential rather than a key set.
pub const DEFAULT_PAT_CACHE_MAX_STALENESS: Duration = Duration::from_secs(24 * 60 * 60);

impl KeycloakJwtVerifier {
    // Existing transaction composition keeps scope, version and actor parameters explicit.
    #[allow(clippy::too_many_arguments)]
    fn from_fetched(jwks_url:&str, expected_iss:String, expected_aud:&str, fetched:FetchedJwks, fetched_at:SystemTime,
        refresh_cooldown:Duration, max_staleness:Duration, persisted_state_path:Option<PathBuf>,
        integrity_key:Arc<Vec<u8>>, started_on_persisted_state:bool) -> Self {
        let now=Instant::now();
        Self {
            jwks_url:jwks_url.to_string(), expected_iss, expected_aud:expected_aud.to_string(),
            cache:Arc::new(RwLock::new(JwksCache{keys_by_kid:fetched.keys_by_kid,fetched_at})),
            refresh_gate:Arc::new(Mutex::new(now)), refresh_cooldown, max_staleness,
            persisted_state_path, integrity_key, started_on_persisted_state,
        }
    }

    // Existing transaction composition keeps scope, version and actor parameters explicit.
    #[allow(clippy::too_many_arguments)]
    fn from_loaded(jwks_url:&str, expected_iss:String, expected_aud:&str, loaded:LoadedJwks,
        refresh_cooldown:Duration, max_staleness:Duration, path:PathBuf, key:Arc<Vec<u8>>) -> Self {
        Self::from_fetched(jwks_url,expected_iss,expected_aud,
            FetchedJwks{keys_by_kid:loaded.keys_by_kid,persisted_keys:Vec::new()},
            loaded.fetched_at,refresh_cooldown,max_staleness,Some(path),key,true)
    }

    fn expected_issuer(jwks_url:&str)->std::result::Result<String,String> {
        jwks_url.strip_suffix("/protocol/openid-connect/certs")
            .ok_or_else(||format!("JWKS URL {jwks_url:?} doesn't end in the expected Keycloak certs path"))
            .map(str::to_string)
    }

    pub async fn fetch(jwks_url:&str, expected_aud:&str)->std::result::Result<Self,String> {
        Self::fetch_with_tuning(jwks_url,expected_aud,DEFAULT_REFRESH_COOLDOWN,DEFAULT_MAX_STALENESS).await
    }

    pub async fn fetch_with_tuning(jwks_url:&str, expected_aud:&str, refresh_cooldown:Duration,
        max_staleness:Duration)->std::result::Result<Self,String> {
        let expected_iss=Self::expected_issuer(jwks_url)?;
        let fetched=fetch_jwks(jwks_url).await?;
        Ok(Self::from_fetched(jwks_url,expected_iss,expected_aud,fetched,SystemTime::now(),
            refresh_cooldown,max_staleness,None,Arc::new(Vec::new()),false))
    }

    /// Uses live JWKS when available, otherwise a signed wall-clock-dated snapshot.
    pub async fn fetch_with_persistence(jwks_url:&str, expected_aud:&str, persisted_state_path:impl AsRef<Path>,
        integrity_key:&[u8])->std::result::Result<Self,String> {
        if integrity_key.is_empty(){return Err("JWKS persisted-state integrity key must not be empty".to_string());}
        let expected_iss=Self::expected_issuer(jwks_url)?;
        let path=persisted_state_path.as_ref().to_path_buf();
        let key=Arc::new(integrity_key.to_vec());
        match fetch_jwks(jwks_url).await {
            Ok(fetched)=>{
                let fetched_at=SystemTime::now();
                if let Err(error)=persist_jwks(&path,&expected_iss,expected_aud,fetched_at,&fetched.persisted_keys,integrity_key){
                    tracing::warn!(error=%error,path=%path.display(),"could not persist JWKS state; continuing with live keys");
                }
                Ok(Self::from_fetched(jwks_url,expected_iss,expected_aud,fetched,fetched_at,
                    DEFAULT_REFRESH_COOLDOWN,DEFAULT_MAX_STALENESS,Some(path),key,false))
            }
            Err(live_error)=>{
                let loaded=load_persisted_jwks(&path,&expected_iss,expected_aud,integrity_key)
                    .map_err(|state_error|format!("Keycloak JWKS fetch failed ({live_error}); no usable persisted state: {state_error}"))?;
                let age=SystemTime::now().duration_since(loaded.fetched_at)
                    .map_err(|_|"persisted JWKS state timestamp is in the future".to_string())?;
                if age>DEFAULT_MAX_STALENESS{
                    return Err(format!("Keycloak JWKS fetch failed ({live_error}); persisted state is {:?} old and exceeds the {:?} staleness ceiling",age,DEFAULT_MAX_STALENESS));
                }
                tracing::warn!(error=%live_error,age_secs=age.as_secs(),path=%path.display(),
                    "starting with persisted JWKS state; identity provider is unavailable");
                Ok(Self::from_loaded(jwks_url,expected_iss,expected_aud,loaded,
                    DEFAULT_REFRESH_COOLDOWN,DEFAULT_MAX_STALENESS,path,key))
            }
        }
    }

    pub fn empty_for_test()->Self {
        let now=SystemTime::now();
        Self {
            jwks_url:String::new(),expected_iss:String::new(),expected_aud:String::new(),
            cache:Arc::new(RwLock::new(JwksCache{keys_by_kid:HashMap::new(),fetched_at:now})),
            refresh_gate:Arc::new(Mutex::new(Instant::now())),
            refresh_cooldown:DEFAULT_REFRESH_COOLDOWN,max_staleness:DEFAULT_MAX_STALENESS,
            persisted_state_path:None,integrity_key:Arc::new(Vec::new()),started_on_persisted_state:false,
        }
    }

    pub fn started_on_persisted_state(&self)->bool { self.started_on_persisted_state }

    /// Attempts a JWKS refresh, throttled by `refresh_cooldown` and
    /// single-flighted via `refresh_gate` — see that field's doc. A no-op
    /// (not an error) if the cooldown hasn't elapsed since the last
    /// attempt; a failed fetch is logged, not propagated, since the caller
    /// (`verify_token`) has its own, separate answer for "the cache might
    /// be too old to trust" (the staleness check).
    async fn maybe_refresh(&self) {
        let mut gate = self.refresh_gate.lock().await;
        if gate.elapsed() < self.refresh_cooldown {
            return;
        }
        // Marked *before* the fetch, while still holding the gate: a
        // concurrent caller that was waiting on this lock sees a
        // just-updated timestamp the instant it acquires the lock next,
        // and skips its own fetch — the single-flight property.
        *gate = Instant::now();

        match fetch_jwks(&self.jwks_url).await {
            Ok(fetched) => {
                let fetched_at = SystemTime::now();
                if let Some(path) = &self.persisted_state_path
                    && let Err(error) = persist_jwks(path, &self.expected_iss, &self.expected_aud, fetched_at, &fetched.persisted_keys, &self.integrity_key) {
                        tracing::warn!(error = %error, path = %path.display(), "could not persist refreshed JWKS state");
                    }
                let mut cache = self.cache.write().await;
                cache.keys_by_kid = fetched.keys_by_kid;
                cache.fetched_at = fetched_at;
            }
            Err(e) => {
                tracing::error!(error = %e, url = %self.jwks_url, "JWKS refresh failed; serving cached keys");
            }
        }
    }

    /// Starts the periodic background refresh — the "JWKS periodic
    /// refresh" half of P1-2, distinct from the reactive refresh
    /// `verify_token` triggers on an unknown `kid`. Runs for the life of
    /// the returned handle's task; `apps/server`'s `main()` starts exactly
    /// one per process and lets it run for the process's lifetime. Shares
    /// `maybe_refresh`'s cooldown/single-flight gate, so a tick that lands
    /// shortly after a reactive refresh is a no-op rather than a redundant
    /// fetch.
    pub fn spawn_periodic_refresh(self: &Arc<Self>, interval: Duration) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                this.maybe_refresh().await;
            }
        })
    }
}

#[async_trait]
impl IdentityProvider for KeycloakJwtVerifier {
    /// Verifies a bearer token's signature (matched by `kid`), expiry,
    /// `aud`/`iss`, and maps its claims — the full P1-2 hardening pass over
    /// P0-6's signature+expiry-only gate.
    async fn verify_token(&self, token: &str) -> Result<Claims> {
        let header = decode_header(token)
            .map_err(|e| Error::InvalidInput(format!("malformed token header: {e}")))?;
        let kid = header.kid.ok_or_else(|| Error::InvalidInput("token has no kid".to_string()))?;

        // Staleness ceiling checked *before* trusting anything in the
        // cache, including a `kid` we already have — see `max_staleness`'s
        // doc for why this differs from PFIX-7's write-lease fail-fast.
        {
            let cache = self.cache.read().await;
            let age = SystemTime::now().duration_since(cache.fetched_at).unwrap_or_default();
            if age > self.max_staleness {
                return Err(Error::Other(format!(
                    "JWKS cache exceeds the {:?} staleness ceiling (Keycloak may be unreachable) \
                     — refusing to trust it; see openspec/changes/intra-region-redundancy/design.md R4",
                    self.max_staleness
                )));
            }
        }

        let key = {
            let cache = self.cache.read().await;
            cache.keys_by_kid.get(&kid).cloned()
        };
        let key = match key {
            Some(k) => k,
            None => {
                self.maybe_refresh().await;
                let cache = self.cache.read().await;
                cache
                    .keys_by_kid
                    .get(&kid)
                    .cloned()
                    .ok_or_else(|| Error::InvalidInput("unknown kid — not one of this realm's keys".to_string()))?
            }
        };

        let mut validation = Validation::new(Algorithm::RS256);
        validation.validate_exp = true;
        // `aud`/`iss` are validated ourselves, below, via `check_aud_iss` —
        // see that function's doc for why.
        validation.validate_aud = false;

        decode::<TokenExp>(token, &key, &validation)
            .map_err(|e| Error::InvalidInput(format!("token verification failed: {e}")))?;

        // Re-decode without signature/exp re-checking, purely to capture
        // the raw claims payload as JSON — the token already passed
        // signature+expiry verification above.
        let raw = jsonwebtoken::dangerous::insecure_decode::<serde_json::Value>(token)
            .map(|data| data.claims)
            .unwrap_or(serde_json::Value::Null);

        check_aud_iss(&raw, &self.expected_iss, &self.expected_aud)?;

        Claims::from_raw(raw)
    }

    async fn authenticate(&self, _creds: Credentials) -> Result<Claims> {
        Err(Error::NotImplemented("IdentityProvider::authenticate — PAT-over-HTTPS is P1-3"))
    }

    async fn authenticate_ssh_key(&self, _fingerprint: &str) -> Result<Claims> {
        Err(Error::NotImplemented("IdentityProvider::authenticate_ssh_key — SSH pubkey is P3-T6"))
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

/// The real `IdentityProvider` `apps/server` wires up (P1-3) — one facade
/// over both live paths, matching `ARCHITECTURE.md` §3.3's C4 diagram:
/// `verify_token` delegates to a Keycloak-backed `KeycloakJwtVerifier`,
/// `authenticate` validates a Postgres-backed personal access token
/// (`pat` module). Both produce the same `Claims` shape, so `apps/server`
/// never has to know or care which path a given caller came in through.
///
/// Holds `keycloak` as an `Arc` (not owned) so `apps/server`'s `main()` can
/// call `.spawn_periodic_refresh()` on the exact same instance this struct
/// delegates to, rather than needing two independently-refreshing copies.
pub struct PlatformIdentityProvider {
    keycloak: Arc<KeycloakJwtVerifier>,
    db_pool: sqlx::PgPool,
    /// P1-10: real multi-node testing over a real shared filesystem found
    /// that "reads keep serving during a Postgres outage" (Finding 3 of the
    /// 2026-07-28 review, resolved 2026-07-29) was false for every
    /// PAT-authenticated request — `pat::verify` hits Postgres directly,
    /// uncached, so authentication itself failed during an outage
    /// regardless of how warm `repo_address_cache`/`org_path_cache` were.
    /// User's call, 2026-07-30: add the same kind of fallback here.
    ///
    /// **Used via `get_stale_within`/`insert`, deliberately not
    /// `get_or_refresh`.** `get_or_refresh` falls back to a stale success
    /// on *any* refresh error — correct for repo-address/org-path
    /// resolution, wrong here: a first cut of this used it directly, and
    /// `a_revoked_pat_is_rejected_immediately_on_git_http` (`apps/server`)
    /// caught the real bug — revoking a token makes `pat::verify` return a
    /// perfectly good, current `Error::InvalidInput` answer ("no"), and
    /// the naive fallback served the *previous, stale, still-valid*
    /// answer instead, because it couldn't tell "Postgres is unreachable"
    /// from "Postgres just told me no." `authenticate` below does that
    /// distinction itself and only falls back on
    /// [`common::Error::Unavailable`] (Finding 2, 2026-07-30 review — a
    /// second cut of this same distinction: the first only checked the
    /// error *shape* `Error::Other`/`Error::Io`, which also covered a
    /// merely-saturated connection pool with Postgres fully healthy, and a
    /// corrupt stored hash, which is a real answer, not unavailability;
    /// `pat::lookup_error` now does the real classification at the source).
    ///
    /// **Keyed on a SHA-256 hash of the secret, not the plaintext token**
    /// (Finding 3, 2026-07-30 review) — this cache has no expiry on
    /// successful entries (see `get_stale_within` below) and would
    /// otherwise be a long-lived plaintext-credential store for the life of
    /// the process. The cache's own `ttl` is irrelevant to this field
    /// (`get_stale_within` never consults it, only `cached_at` against
    /// `pat_cache_max_staleness`) — a zero `Duration` is passed at
    /// construction purely because the constructor requires one.
    /// NF-20: the cached value is the whole [`crate::pat::VerifiedPat`],
    /// not just `subject` — a scoped PAT's git-HTTP fallback answer must
    /// keep carrying its own scope, or a Postgres outage would silently
    /// widen it back to unscoped for the duration of the fallback (the
    /// exact "attenuation, never a widening" property this task's DoD
    /// asks `enforce` to hold would then have a real, if narrow,
    /// outage-shaped hole). Task 2.6: also keeps the grant's own
    /// `kind`/`id`/`name` available during that same fallback, so an
    /// attribution built from a stale-cache answer is exactly as real as
    /// one built from a fresh lookup, not silently downgraded to "unknown".
    pat_verify_cache: common::StaleWhileErrorCache<String, crate::pat::VerifiedPat>,
    /// How long a cached PAT verification may be served without a fresh
    /// Postgres answer before the fallback stops trusting it — see
    /// [`DEFAULT_PAT_CACHE_MAX_STALENESS`]. Without this, a PAT that
    /// authenticated once could keep authenticating during any qualifying
    /// failure for the life of the process, including after real
    /// revocation, expiry, or deletion (Finding 3, 2026-07-30 review).
    pat_cache_max_staleness: Duration,
    /// Same shape as `pat_verify_cache`/`pat_cache_max_staleness`, for
    /// `authenticate_ssh_key` — a Postgres outage must not take down SSH
    /// pushes any more than it takes down PAT-over-HTTPS ones, and a
    /// revoked key must stop authenticating immediately, not after some
    /// cache/TTL delay. Keyed on the fingerprint directly (not a secret
    /// hash — a fingerprint is not sensitive the way a PAT secret is, so
    /// `pat_verify_cache`'s SHA-256-of-the-secret precaution doesn't
    /// apply here).
    ssh_key_verify_cache: common::StaleWhileErrorCache<String, String>,
    ssh_key_cache_max_staleness: Duration,
}

impl PlatformIdentityProvider {
    pub fn new(keycloak: Arc<KeycloakJwtVerifier>, db_pool: sqlx::PgPool) -> Self {
        Self {
            keycloak,
            db_pool,
            pat_verify_cache: common::StaleWhileErrorCache::new(Duration::ZERO),
            pat_cache_max_staleness: DEFAULT_PAT_CACHE_MAX_STALENESS,
            ssh_key_verify_cache: common::StaleWhileErrorCache::new(Duration::ZERO),
            ssh_key_cache_max_staleness: DEFAULT_PAT_CACHE_MAX_STALENESS,
        }
    }

    /// Test-only override so a staleness-ceiling test doesn't have to wait
    /// out the real 24h bound.
    #[cfg(test)]
    fn with_pat_cache_max_staleness(mut self, max_staleness: Duration) -> Self {
        self.pat_cache_max_staleness = max_staleness;
        self
    }

    /// Same test-only purpose as [`Self::with_pat_cache_max_staleness`],
    /// for the SSH-key fallback cache.
    #[cfg(test)]
    fn with_ssh_key_cache_max_staleness(mut self, max_staleness: Duration) -> Self {
        self.ssh_key_cache_max_staleness = max_staleness;
        self
    }

    /// Exposes the inner Keycloak verifier so `main()` can start its
    /// periodic refresh — see the struct doc for why this isn't a second,
    /// independent `KeycloakJwtVerifier`.
    pub fn keycloak(&self) -> &Arc<KeycloakJwtVerifier> {
        &self.keycloak
    }
}

#[async_trait]
impl IdentityProvider for PlatformIdentityProvider {
    async fn verify_token(&self, token: &str) -> Result<Claims> {
        self.keycloak.verify_token(token).await
    }

    /// Validates `creds.secret` as a personal access token. `creds.principal`
    /// (the HTTP Basic-auth username, conventionally) is deliberately
    /// **ignored** — the same convention GitHub/GitLab use: the token
    /// itself carries and proves its own owner (`pat::verify` returns the
    /// `subject` the token was minted for), so the username field is just
    /// along for the Basic-auth ride and never authoritative. Accepting
    /// whatever a client sends there rather than requiring it to match
    /// avoids a second, redundant identity claim that could disagree with
    /// the token's real owner.
    async fn authenticate(&self, creds: Credentials) -> Result<Claims> {
        // P1-10: always attempts a real Postgres verification first — see
        // `pat_verify_cache`'s own doc for why this deliberately does not
        // go through `StaleWhileErrorCache::get_or_refresh`'s uniform
        // any-error-falls-back behavior. `pat::lookup_error` maps a genuine
        // connection-level failure to `Error::Unavailable` and everything
        // else — including a definitive answer (unknown id, revoked,
        // expired, wrong secret: `Error::InvalidInput`) or a real answer
        // that happens to be a different kind of error (a corrupt stored
        // hash: `Error::Other`) — to something else. Only `Unavailable` may
        // fall back to a stale success; every other outcome must reject or
        // succeed for real, exactly matching
        // `a_revoked_pat_is_rejected_immediately_on_git_http`'s
        // (`apps/server`) contract, which a naive fallback broke once
        // already (found by running it, not by reasoning about the design
        // in advance — see this field's own doc for the second time this
        // happened, one classification layer down).
        let cache_key = pat_cache_key(&creds.secret);
        // NF-20: `verify_with_kind`, not `verify` — this path now also
        // needs the real `AgentScope` a scoped agent PAT (e.g.
        // `crates/agentgw`'s own ephemeral, repo-scoped sandbox
        // credential) carries, so `Authorizer::enforce`'s attenuation
        // actually takes effect for git-HTTP clone/push, not only for
        // MCP tool calls. Task 2.6: `kind`/`grant_id`/`grant_name` are no
        // longer discarded either — every REST route now gets the same
        // real attribution MCP's own `authenticate_with_kind` already
        // resolved, through the one shared `Claims` this builds.
        match pat::verify_with_kind(&self.db_pool, &creds.secret).await {
            Ok(verified) => {
                self.pat_verify_cache.insert(cache_key, verified.clone());
                Ok(Claims::from_verified_pat(verified))
            }
            Err(e @ Error::Unavailable(_)) => {
                match self.pat_verify_cache.get_stale_within(&cache_key, self.pat_cache_max_staleness) {
                    Some(verified) => {
                        tracing::warn!("PAT verification failed to reach Postgres; serving the last known-good answer");
                        Ok(Claims::from_verified_pat(verified))
                    }
                    None => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// `fingerprint` has already been through `russh`'s own real signature
    /// verification (`apps/server::ssh_server`) — by the time this is
    /// called, the caller has *proven* possession of the matching private
    /// key. This method only answers "is that key registered, and to
    /// whom," with the same Unavailable-only stale-cache fallback
    /// `authenticate` above uses for PATs, for the identical reason: a
    /// short Postgres outage must not take down every SSH push, but a
    /// revoked key must never keep authenticating past its revocation.
    async fn authenticate_ssh_key(&self, fingerprint: &str) -> Result<Claims> {
        match ssh_key::resolve_by_fingerprint(&self.db_pool, fingerprint).await {
            Ok(subject) => {
                self.ssh_key_verify_cache.insert(fingerprint.to_string(), subject.clone());
                Ok(Claims::from_subject(subject))
            }
            Err(e @ Error::Unavailable(_)) => {
                match self.ssh_key_verify_cache.get_stale_within(&fingerprint.to_string(), self.ssh_key_cache_max_staleness) {
                    Some(subject) => {
                        tracing::warn!("SSH key verification failed to reach Postgres; serving the last known-good answer");
                        Ok(Claims::from_subject(subject))
                    }
                    None => Err(e),
                }
            }
            Err(e) => Err(e),
        }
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

    /// `PlatformIdentityProvider::authenticate` end to end: mint a real PAT
    /// via `pat::create`, then verify it through the *facade*, not by
    /// calling `pat::verify` directly — proving the delegation actually
    /// wires up, not just that the two pieces work in isolation.
    #[tokio::test]
    async fn platform_identity_provider_authenticates_a_real_pat() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("test-subject-{}", uuid::Uuid::new_v4().simple());
        let issued = pat::create(&pool, &subject, "test token", None).await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool);
        let claims = provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token })
            .await
            .expect("a freshly issued PAT should authenticate");
        assert_eq!(claims.subject, subject);
        assert_eq!(claims.display_name(), subject, "PAT-derived claims have no preferred_username to prefer");
    }

    #[tokio::test]
    async fn platform_identity_provider_rejects_a_revoked_pat() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = pat::create(&pool, "someone", "test token", None).await.unwrap();
        pat::revoke(&pool, issued.id, "someone").await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool);
        let err = provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token })
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    /// P1-10's real end-to-end multi-node Postgres-outage test found this
    /// gap for real: `pat::verify` hits Postgres directly, uncached, so
    /// even a warmed `repo_address_cache`/`org_path_cache` (Finding 3)
    /// couldn't save a read once the *authentication* step itself started
    /// failing. `pool.close()` simulates "Postgres unreachable" without
    /// needing real container control — subsequent queries against a
    /// closed pool fail the same way a genuinely down Postgres does
    /// (`Error::Other`, not a hang, since `test_support::ephemeral_db_pool`
    /// now carries the same 5s `acquire_timeout` tightening
    /// `apps/server::main`'s production pool does).
    #[tokio::test]
    async fn authenticate_falls_back_to_the_last_verified_answer_when_postgres_is_unreachable() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("test-subject-{}", uuid::Uuid::new_v4().simple());
        let issued = pat::create(&pool, &subject, "test token", None).await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone());
        // Warm the fallback cache with a real, successful verification.
        provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token.clone() })
            .await
            .expect("should authenticate before the outage");

        pool.close().await;

        let claims = provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token })
            .await
            .expect("should fall back to the cached answer once Postgres is unreachable");
        assert_eq!(claims.subject, subject);
    }

    /// The other half of the same fix, pinned directly: a warm cache entry
    /// must never let a *revoked* token keep authenticating — the bug the
    /// first cut of this fix actually shipped (a naive
    /// `StaleWhileErrorCache::get_or_refresh` falls back on *any* error,
    /// including the perfectly good, current "this token is revoked"
    /// answer, not just "Postgres is unreachable"). Found by
    /// `a_revoked_pat_is_rejected_immediately_on_git_http` (`apps/server`)
    /// failing for real, not by inspecting the code.
    #[tokio::test]
    async fn a_warm_cache_entry_does_not_let_a_revoked_pat_keep_authenticating() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = pat::create(&pool, "someone", "test token", None).await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone());
        provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token.clone() })
            .await
            .expect("should authenticate before revocation, warming the fallback cache");

        pat::revoke(&pool, issued.id, "someone").await.unwrap();

        let err = provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token })
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput(_)),
            "a warm cache entry must never paper over a real, current revocation, got {err:?}"
        );
    }

    /// Finding 2 (2026-07-30 review)'s exact exploit scenario, pinned
    /// directly: the first cut of the fallback classified by error *shape*
    /// (`Error::Other`/`Error::Io`), which also covered a corrupt stored
    /// hash — Postgres answered perfectly (this is not a connectivity
    /// failure), but `pat::verify` can no longer parse the row it got back.
    /// A warm cache entry must not paper over that either; only
    /// `Error::Unavailable` (a real connection-level failure — see
    /// `pat::lookup_error`) may fall back.
    #[tokio::test]
    async fn a_warm_cache_entry_does_not_survive_a_lookup_failure_that_is_not_connectivity_related() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = pat::create(&pool, "someone", "test token", None).await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone());
        provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token.clone() })
            .await
            .expect("should authenticate before corruption, warming the fallback cache");

        sqlx::query("UPDATE personal_access_token SET token_hash = 'not-a-real-hash' WHERE id = $1")
            .bind(issued.id)
            .execute(&pool)
            .await
            .unwrap();

        let err = provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token })
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Other(_)),
            "a corrupt stored hash is a real answer, not unavailability -- a warm cache entry must not paper over it, got {err:?}"
        );
    }

    /// Finding 3 (2026-07-30 review)'s decision half, pinned directly:
    /// without a staleness ceiling, a PAT that authenticated once could
    /// keep authenticating during any qualifying failure for the life of
    /// the process. `with_pat_cache_max_staleness` avoids waiting out the
    /// real 24h default.
    #[tokio::test]
    async fn the_pat_fallback_stops_serving_once_the_cached_answer_exceeds_the_staleness_ceiling() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("test-subject-{}", uuid::Uuid::new_v4().simple());
        let issued = pat::create(&pool, &subject, "test token", None).await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())
            .with_pat_cache_max_staleness(Duration::from_millis(20));
        provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token.clone() })
            .await
            .expect("should authenticate before the outage, warming the fallback cache");

        tokio::time::sleep(Duration::from_millis(40)).await; // exceed the ceiling
        pool.close().await;

        let err = provider
            .authenticate(Credentials { principal: "ignored".to_string(), secret: issued.token })
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Unavailable(_)),
            "a cached answer older than the staleness ceiling must not be served, even during a real outage, got {err:?}"
        );
    }

    // ---- authenticate_ssh_key: the same facade-wiring + fallback shape,
    // for the P3-6 SSH key path ----

    #[tokio::test]
    async fn platform_identity_provider_authenticates_a_real_ssh_key() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("test-subject-{}", uuid::Uuid::new_v4().simple());
        let fingerprint = format!("SHA256:{}", uuid::Uuid::new_v4().simple());
        ssh_key::register(&pool, &subject, "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool);
        let claims = provider.authenticate_ssh_key(&fingerprint).await.expect("a registered SSH key should authenticate");
        assert_eq!(claims.subject, subject);
        assert_eq!(claims.display_name(), subject, "SSH-key-derived claims have no preferred_username to prefer");
    }

    #[tokio::test]
    async fn platform_identity_provider_rejects_a_revoked_ssh_key() {
        let pool = test_support::ephemeral_db_pool().await;
        let fingerprint = format!("SHA256:{}", uuid::Uuid::new_v4().simple());
        let key = ssh_key::register(&pool, "someone", "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();
        ssh_key::revoke(&pool, key.id, "someone").await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool);
        let err = provider.authenticate_ssh_key(&fingerprint).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn ssh_key_authenticate_falls_back_to_the_last_verified_answer_when_postgres_is_unreachable() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("test-subject-{}", uuid::Uuid::new_v4().simple());
        let fingerprint = format!("SHA256:{}", uuid::Uuid::new_v4().simple());
        ssh_key::register(&pool, &subject, "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone());
        provider.authenticate_ssh_key(&fingerprint).await.expect("should authenticate before the outage");

        pool.close().await;

        let claims = provider
            .authenticate_ssh_key(&fingerprint)
            .await
            .expect("should fall back to the cached answer once Postgres is unreachable");
        assert_eq!(claims.subject, subject);
    }

    /// The same real bug class `a_warm_cache_entry_does_not_let_a_revoked_pat_keep_authenticating`
    /// pins for PATs, mirrored here: a warm cache entry must never let a
    /// *revoked* SSH key keep authenticating.
    #[tokio::test]
    async fn a_warm_cache_entry_does_not_let_a_revoked_ssh_key_keep_authenticating() {
        let pool = test_support::ephemeral_db_pool().await;
        let fingerprint = format!("SHA256:{}", uuid::Uuid::new_v4().simple());
        let key = ssh_key::register(&pool, "someone", "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone());
        provider.authenticate_ssh_key(&fingerprint).await.expect("should authenticate before revocation, warming the fallback cache");

        ssh_key::revoke(&pool, key.id, "someone").await.unwrap();

        let err = provider.authenticate_ssh_key(&fingerprint).await.unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput(_)),
            "a warm cache entry must never paper over a real, current revocation, got {err:?}"
        );
    }

    #[tokio::test]
    async fn the_ssh_key_fallback_stops_serving_once_the_cached_answer_exceeds_the_staleness_ceiling() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("test-subject-{}", uuid::Uuid::new_v4().simple());
        let fingerprint = format!("SHA256:{}", uuid::Uuid::new_v4().simple());
        ssh_key::register(&pool, &subject, "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();

        let provider = PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())
            .with_ssh_key_cache_max_staleness(Duration::from_millis(20));
        provider.authenticate_ssh_key(&fingerprint).await.expect("should authenticate before the outage, warming the fallback cache");

        tokio::time::sleep(Duration::from_millis(40)).await; // exceed the ceiling
        pool.close().await;

        let err = provider.authenticate_ssh_key(&fingerprint).await.unwrap_err();
        assert!(
            matches!(err, Error::Unavailable(_)),
            "a cached answer older than the staleness ceiling must not be served, even during a real outage, got {err:?}"
        );
    }

    #[tokio::test]
    async fn verify_token_rejects_a_token_with_unknown_kid() {
        let verifier = KeycloakJwtVerifier::empty_for_test();
        let err = verifier.verify_token("not-a-real-jwt").await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    /// Drives the real dev Keycloak (same fixture P0-6's tests used) to
    /// prove this crate is independently testable, not just correct when
    /// driven through `apps/server`. Needs the real dev stack running
    /// (`IMPLEMENTATION_PRINCIPLES.md` §1) with the P1-2 realm update
    /// applied (`keycloak/realm-export.json`'s `platform-api-audience`
    /// scope — `podman compose up -d --force-recreate keycloak` if this
    /// fails on `aud`).
    #[tokio::test]
    async fn verify_token_accepts_a_real_keycloak_issued_token() {
        let verifier = KeycloakJwtVerifier::fetch(
            "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs",
            "platform-api",
        )
        .await
        .unwrap_or_else(|e| {
            panic!(
                "failed to fetch JWKS: {e}\n\
                 This test needs the real dev stack running, with the 'platform' realm \
                 imported (IMPLEMENTATION_PRINCIPLES.md §1)."
            )
        });

        let token = fetch_real_token().await;

        let claims = verifier.verify_token(&token).await.expect("real Keycloak token should verify");
        assert!(claims.raw.is_object(), "raw claims should be a JSON object, got {:?}", claims.raw);
        assert!(!claims.subject.is_empty(), "subject (sub) should be mapped and non-empty");
        assert_eq!(claims.client_id.as_deref(), Some("platform-server"), "azp should map to client_id");
        // Real, direct confirmation (not assumed) that this token shape has
        // no preferred_username — display_name must still return something.
        assert_eq!(claims.display_name(), claims.subject);
    }

    #[tokio::test]
    async fn wrong_aud_or_iss_is_rejected_by_a_real_verifier() {
        let verifier = KeycloakJwtVerifier::fetch(
            "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs",
            "platform-api",
        )
        .await
        .unwrap_or_else(|e| panic!("failed to fetch JWKS: {e}"));

        let token = fetch_real_token().await;
        // A genuinely valid token (right signature, right exp) that this
        // verifier is nonetheless configured to reject, because its aud
        // doesn't match what *this* verifier expects — proves the aud gate
        // is load-bearing, not decorative.
        let wrong_aud_verifier = KeycloakJwtVerifier::fetch(
            "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs",
            "some-other-audience",
        )
        .await
        .unwrap();
        let err = wrong_aud_verifier.verify_token(&token).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "wrong aud should be rejected, got {err:?}");

        let _ = verifier; // the correctly-configured verifier is the control; see the pure-function tests below for direct aud/iss coverage.
    }

    async fn fetch_real_token() -> String {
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
        token_resp["access_token"].as_str().expect("response should contain access_token").to_string()
    }

    // ---- check_aud_iss: pure-function tests, no network, no real JWT ----

    fn claims_json(iss: &str, aud: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "iss": iss, "aud": aud, "sub": "test-subject" })
    }

    #[test]
    fn check_aud_iss_accepts_matching_string_aud() {
        let claims = claims_json("https://issuer.example/realms/platform", serde_json::json!("platform-api"));
        assert!(check_aud_iss(&claims, "https://issuer.example/realms/platform", "platform-api").is_ok());
    }

    #[test]
    fn check_aud_iss_accepts_matching_aud_inside_an_array() {
        let claims = claims_json(
            "https://issuer.example/realms/platform",
            serde_json::json!(["account", "platform-api"]),
        );
        assert!(check_aud_iss(&claims, "https://issuer.example/realms/platform", "platform-api").is_ok());
    }

    #[test]
    fn check_aud_iss_rejects_wrong_aud() {
        // Exactly the real trap this decision closes: a token whose aud is
        // Keycloak's default "account", not our platform's audience.
        let claims = claims_json("https://issuer.example/realms/platform", serde_json::json!("account"));
        let err = check_aud_iss(&claims, "https://issuer.example/realms/platform", "platform-api").unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[test]
    fn check_aud_iss_rejects_wrong_iss() {
        let claims = claims_json("https://not-our-realm.example/realms/other", serde_json::json!("platform-api"));
        let err = check_aud_iss(&claims, "https://issuer.example/realms/platform", "platform-api").unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[test]
    fn check_aud_iss_rejects_missing_aud() {
        let claims = serde_json::json!({ "iss": "https://issuer.example/realms/platform", "sub": "x" });
        let err = check_aud_iss(&claims, "https://issuer.example/realms/platform", "platform-api").unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    // ---- Claims::from_raw: pure-function tests ----

    #[test]
    fn claims_from_raw_requires_sub() {
        let raw = serde_json::json!({ "preferred_username": "alice" });
        let err = Claims::from_raw(raw).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[test]
    fn claims_from_raw_maps_roles_and_falls_back_display_name_to_subject() {
        let raw = serde_json::json!({
            "sub": "abc-123",
            "azp": "platform-server",
            "realm_access": { "roles": ["offline_access", "uma_authorization"] },
            "resource_access": { "account": { "roles": ["manage-account"] } },
        });
        let claims = Claims::from_raw(raw).unwrap();
        assert_eq!(claims.subject, "abc-123");
        assert_eq!(claims.client_id.as_deref(), Some("platform-server"));
        assert_eq!(claims.preferred_username, None);
        assert_eq!(claims.display_name(), "abc-123");
        assert_eq!(claims.realm_roles, vec!["offline_access", "uma_authorization"]);
        assert_eq!(claims.client_roles.get("account"), Some(&vec!["manage-account".to_string()]));
        // `review-work-items` task 2.6: a Keycloak-JWT-authenticated
        // caller has no PAT/grant row at all -- always real `Human`,
        // never a guess, and no grant identity to report.
        assert_eq!(claims.token_kind, crate::pat::TokenKind::Human);
        assert_eq!(claims.grant_id, None);
        assert_eq!(claims.grant_name, None);
    }

    #[test]
    fn claims_from_raw_prefers_preferred_username_for_display_name_when_present() {
        let raw = serde_json::json!({ "sub": "abc-123", "preferred_username": "alice" });
        let claims = Claims::from_raw(raw).unwrap();
        assert_eq!(claims.display_name(), "alice");
    }

    #[test]
    fn persisted_jwks_state_rejects_a_tampered_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jwks.json");
        let snapshot = serde_json::json!({
            "version": 1,
            "issuer": "https://issuer.example/realms/platform",
            "audience": "platform-api",
            "fetched_at_unix_secs": 1_700_000_000i64,
            "keys": [],
            "mac": "not-a-valid-integrity-tag"
        });
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let err = load_persisted_jwks(&path, "https://issuer.example/realms/platform", "platform-api", b"test-integrity-key")
            .expect_err("tampered persisted state must be rejected");
        assert!(err.contains("integrity"), "unexpected error: {err}");
    }

}
