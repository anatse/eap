//! Personal access tokens (P1-3, `P1-T2`) — the git-protocol path's second
//! way in (`ARCHITECTURE.md` §3.3's "one claims format, three ways to get
//! there"), for HTTPS clients that can't do a browser OIDC redirect.
//!
//! **Token shape: `pat_<id>_<secret>`.** `id` is the row's primary key —
//! not secret, used purely for an O(1) lookup — and `secret` is the actual
//! credential, argon2-hashed at rest. This is the standard shape for a
//! reason: argon2 is deliberately slow (that's the point, for offline
//! brute-force resistance), so verifying a presented token against *every*
//! stored hash would make login cost scale with the number of tokens ever
//! issued. Embedding the id sidesteps that without needing a second,
//! fast-hash lookup column — which the DoD explicitly rules out ("PATs are
//! never stored except as an argon2 hash": one hash column, one purpose).
//!
//! **The secret's randomness comes from two `Uuid::new_v4()`s** (32 bytes,
//! 256 bits) rather than a separate high-level `rand`-crate dependency —
//! `uuid`'s v4 generation already draws from the OS CSPRNG, and this crate
//! needs `uuid` regardless (`id` is one). `rand_core` is still a direct
//! dependency, but only for `OsRng` to seed argon2's salt — `password-hash`
//! re-exports `rand_core` without its `getrandom` feature enabled, so
//! `OsRng` isn't reachable through that re-export; pulling the same
//! `rand_core` version in directly with `getrandom` on is less surprising
//! than reaching into a dependency's dependency's feature flags.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{DateTime, Utc};
use common::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

const TOKEN_PREFIX: &str = "pat";

/// Distinguishes an agent-issued token from a human one (Phase 7, 7A;
/// `ARCHITECTURE.md` §4.13: "a distinct principal *kind*") — stored
/// alongside the token. Every pre-existing auth path (JWT, SSH, and
/// `create`/`verify` themselves) is completely unchanged by this: the
/// column defaults to `human`, and only the two new functions below
/// ([`create_agent`], [`verify_with_kind`]) ever read or write `agent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Human,
    Agent,
}

impl TokenKind {
    fn from_db_str(s: &str) -> Self {
        match s {
            "agent" => TokenKind::Agent,
            _ => TokenKind::Human,
        }
    }
}

/// A freshly minted token: `id` for bookkeeping (revocation, listing),
/// `token` is the full secret string — shown to the caller **exactly
/// once**. Nothing that could reconstruct `token` is ever persisted;
/// losing it means generating a new one.
#[derive(Debug)]
pub struct IssuedToken {
    pub id: Uuid,
    pub token: String,
}

/// Mints a new PAT for `subject` (the identity that will own it — the
/// caller authenticated this already; this function trusts its input) and
/// stores only an argon2 hash of the secret half.
pub async fn create(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>) -> Result<IssuedToken> {
    insert(pool, subject, name, expires_at, "human").await
}

/// Mints an agent-kind PAT (Phase 7, 7A) — identical mechanism to
/// [`create`] (same secret generation, same argon2 hash-at-rest), the
/// only difference is the stored `kind`. This is deliberately the *only*
/// new minting surface 7A's agent identity needs — see [`TokenKind`]'s
/// own doc for why nothing else about PAT auth changes.
pub async fn create_agent(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>) -> Result<IssuedToken> {
    insert(pool, subject, name, expires_at, "agent").await
}

async fn insert(pool: &PgPool, subject: &str, name: &str, expires_at: Option<DateTime<Utc>>, kind: &str) -> Result<IssuedToken> {
    let id = Uuid::new_v4();
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

    let salt = SaltString::generate(&mut rand_core::OsRng);
    let hash = Argon2::default()
        .hash_password(secret.as_bytes(), &salt)
        .map_err(|e| Error::Other(format!("failed to hash PAT secret: {e}")))?
        .to_string();

    sqlx::query("INSERT INTO personal_access_token (id, subject, name, token_hash, expires_at, kind) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(subject)
        .bind(name)
        .bind(&hash)
        .bind(expires_at)
        .bind(kind)
        .execute(pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store PAT: {e}")))?;

    Ok(IssuedToken { id, token: format!("{TOKEN_PREFIX}_{id}_{secret}") })
}

/// Classifies a failure to reach `personal_access_token` as
/// [`Error::Unavailable`] (a connection-level failure — Postgres itself may
/// be perfectly healthy, e.g. a saturated pool under ordinary load) versus
/// [`Error::Other`] (Postgres was reached and something else went wrong,
/// e.g. a protocol/decode error). Finding 2 (2026-07-30 review): this
/// distinction is what `auth::PlatformIdentityProvider::authenticate`'s
/// stale-answer fallback keys on — only the former may serve a cached
/// success instead of propagating the error. `PoolTimedOut`/`PoolClosed`
/// are included even though the pool being saturated doesn't strictly mean
/// Postgres is down: from a caller's point of view "I could not get an
/// answer in time" is unavailability, and treating it as anything else
/// would defeat the whole point of adding a fallback for outages, which
/// manifest as exactly this from the pool's perspective too.
fn lookup_error(e: sqlx::Error) -> Error {
    let unavailable = matches!(
        e,
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::WorkerCrashed | sqlx::Error::Tls(_)
    );
    if unavailable {
        Error::Unavailable(format!("failed to look up PAT: {e}"))
    } else {
        Error::Other(format!("failed to look up PAT: {e}"))
    }
}

/// Parses `pat_<id>_<secret>`, looks up that row, and verifies the secret
/// against its stored hash. Rejects (as [`Error::InvalidInput`], the same
/// variant every other auth failure in this crate uses — deliberately not
/// distinguishing "wrong secret" from "revoked" from "expired" from
/// "unknown id" in the error a caller sees, to avoid handing an attacker a
/// free oracle for which of those is true) if the token doesn't parse, the
/// row doesn't exist, it's revoked, it's expired, or the secret is wrong.
///
/// The lookup itself can also fail with [`Error::Unavailable`] (a
/// connection-level failure — see [`lookup_error`]) or [`Error::Other`]
/// (Postgres was reached but something else went wrong, including a
/// corrupt stored hash) — both real failures, but only the former is a
/// candidate for `auth::PlatformIdentityProvider::authenticate`'s
/// stale-answer fallback (Finding 2, 2026-07-30 review).
///
/// Returns the owning `subject` on success — the caller maps that onto
/// `Claims`, matching every other identity path's shape.
pub async fn verify(pool: &PgPool, presented: &str) -> Result<String> {
    verify_row(pool, presented).await.map(|(subject, _kind)| subject)
}

/// Same as [`verify`], but also returns the token's [`TokenKind`] — the
/// Agent Gateway's own auth path (`crates/agentgw`) needs to know
/// whether a caller is agent-kind; every pre-existing caller keeps using
/// [`verify`] and is unaffected by this addition.
pub async fn verify_with_kind(pool: &PgPool, presented: &str) -> Result<(String, TokenKind)> {
    verify_row(pool, presented).await
}

/// `(subject, token_hash, expires_at, revoked_at, kind)`.
type PatRow = (String, String, Option<DateTime<Utc>>, Option<DateTime<Utc>>, String);

async fn verify_row(pool: &PgPool, presented: &str) -> Result<(String, TokenKind)> {
    let (id, secret) = parse(presented).ok_or_else(|| Error::InvalidInput("malformed PAT".to_string()))?;

    let row: Option<PatRow> = sqlx::query_as(
        "SELECT subject, token_hash, expires_at, revoked_at, kind FROM personal_access_token WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(lookup_error)?;

    let (subject, token_hash, expires_at, revoked_at, kind) =
        row.ok_or_else(|| Error::InvalidInput("PAT rejected".to_string()))?;

    if revoked_at.is_some() {
        return Err(Error::InvalidInput("PAT rejected".to_string()));
    }
    if let Some(expires_at) = expires_at {
        if expires_at < Utc::now() {
            return Err(Error::InvalidInput("PAT rejected".to_string()));
        }
    }

    let hash = PasswordHash::new(&token_hash).map_err(|e| Error::Other(format!("stored PAT hash is corrupt: {e}")))?;
    Argon2::default()
        .verify_password(secret.as_bytes(), &hash)
        .map_err(|_| Error::InvalidInput("PAT rejected".to_string()))?;

    Ok((subject, TokenKind::from_db_str(&kind)))
}

/// Revokes a PAT immediately — `verify` above rejects it on the very next
/// call, not after some cache/TTL delay, matching the DoD's "revoked PAT
/// rejected immediately" verbatim. Idempotent: revoking an already-revoked
/// (or nonexistent) token is not an error, since the caller's intent —
/// "this token must not work" — is already satisfied either way.
pub async fn revoke(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query("UPDATE personal_access_token SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| Error::Other(format!("failed to revoke PAT: {e}")))?;
    Ok(())
}

fn parse(presented: &str) -> Option<(Uuid, &str)> {
    let rest = presented.strip_prefix(TOKEN_PREFIX)?.strip_prefix('_')?;
    let (id_str, secret) = rest.split_once('_')?;
    let id = Uuid::parse_str(id_str).ok()?;
    if secret.is_empty() {
        return None;
    }
    Some((id, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_subject() -> String {
        format!("test-subject-{}", Uuid::new_v4().simple())
    }

    #[tokio::test]
    async fn a_freshly_issued_token_verifies_and_returns_its_subject() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let issued = create(&pool, &subject, "test token", None).await.unwrap();

        let verified_subject = verify(&pool, &issued.token).await.unwrap();
        assert_eq!(verified_subject, subject);
    }

    /// Phase 7 (7A): a plain `create`d token is `Human`-kind by default
    /// (the migration's own `DEFAULT 'human'`, exercised here rather than
    /// just read off the schema), and `create_agent` is the one new
    /// surface that actually produces `Agent`-kind — both verified
    /// through [`verify_with_kind`], the same function
    /// `crates/agentgw`'s own auth path will call.
    #[tokio::test]
    async fn create_agent_is_distinguishable_from_a_human_pat_via_verify_with_kind() {
        let pool = test_support::ephemeral_db_pool().await;

        let human = create(&pool, &unique_subject(), "human token", None).await.unwrap();
        let (_, human_kind) = verify_with_kind(&pool, &human.token).await.unwrap();
        assert_eq!(human_kind, TokenKind::Human);

        let agent_subject = unique_subject();
        let agent = create_agent(&pool, &agent_subject, "agent token", None).await.unwrap();
        let (verified_subject, agent_kind) = verify_with_kind(&pool, &agent.token).await.unwrap();
        assert_eq!(verified_subject, agent_subject);
        assert_eq!(agent_kind, TokenKind::Agent);
    }

    #[tokio::test]
    async fn a_revoked_token_is_rejected_immediately() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = create(&pool, &unique_subject(), "test token", None).await.unwrap();
        verify(&pool, &issued.token).await.expect("should verify before revocation");

        revoke(&pool, issued.id).await.unwrap();

        let err = verify(&pool, &issued.token).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn an_expired_token_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let already_expired = Utc::now() - chrono::Duration::seconds(1);
        let issued = create(&pool, &unique_subject(), "test token", Some(already_expired)).await.unwrap();

        let err = verify(&pool, &issued.token).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn a_token_with_the_wrong_secret_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = create(&pool, &unique_subject(), "test token", None).await.unwrap();

        // Right id, wrong secret — proves the secret is actually checked,
        // not just the id's existence.
        let tampered = format!("pat_{}_{}", issued.id, "0".repeat(64));
        let err = verify(&pool, &tampered).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn an_unknown_id_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let bogus = format!("pat_{}_{}", Uuid::new_v4(), "a".repeat(64));
        let err = verify(&pool, &bogus).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[test]
    fn parse_rejects_malformed_tokens() {
        assert!(parse("not-a-pat").is_none());
        assert!(parse("pat_not-a-uuid_secret").is_none());
        assert!(parse(&format!("pat_{}_", Uuid::new_v4())).is_none(), "empty secret should be rejected");
        assert!(parse(&format!("pat_{}", Uuid::new_v4())).is_none(), "missing secret segment should be rejected");
    }

    #[test]
    fn parse_accepts_a_well_formed_token() {
        let id = Uuid::new_v4();
        let token = format!("pat_{id}_abc123");
        let (parsed_id, secret) = parse(&token).unwrap();
        assert_eq!(parsed_id, id);
        assert_eq!(secret, "abc123");
    }

    /// The DoD, pinned directly: inspect the row a real `create()` call
    /// wrote, and assert the only thing resembling a credential in it is
    /// an argon2 PHC-format hash — never the raw secret, never a
    /// second/faster lookup hash.
    #[tokio::test]
    async fn db_inspection_a_pat_is_stored_only_as_an_argon2_hash() {
        let pool = test_support::ephemeral_db_pool().await;
        let issued = create(&pool, &unique_subject(), "test token", None).await.unwrap();
        let (_id, secret) = parse(&issued.token).unwrap();

        let (stored_hash,): (String,) =
            sqlx::query_as("SELECT token_hash FROM personal_access_token WHERE id = $1")
                .bind(issued.id)
                .fetch_one(&pool)
                .await
                .unwrap();

        assert!(
            stored_hash.starts_with("$argon2"),
            "token_hash should be an argon2 PHC-format hash, got {stored_hash:?}"
        );
        assert!(
            !stored_hash.contains(secret),
            "the raw secret must never appear inside the stored hash"
        );
        assert_ne!(stored_hash, secret, "the stored value must not just be the raw secret");
    }
}
