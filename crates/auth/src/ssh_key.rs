//! SSH public keys (P3-6, `P3-T6`) — the git-protocol path's third way in
//! (`ARCHITECTURE.md` §3.3's "one claims format, three ways to get
//! there": Keycloak JWT, PAT-over-HTTPS, and now this). Mirrors `pat.rs`'s
//! shape (registration, lookup, revocation, the same `Error::Unavailable`
//! vs. definitive-answer classification for `IdentityProvider`'s
//! stale-cache fallback) with one deliberate difference: **no argon2
//! hashing**. A public key is not a secret at rest — hashing it buys
//! nothing a direct indexed lookup doesn't already give, since possessing
//! the public key material is not enough to authenticate. `apps/server`'s
//! SSH server (`russh`) verifies the client actually holds the matching
//! *private* key via a real cryptographic signature before this module is
//! ever consulted; this module's only job is "is this fingerprint
//! registered, and to whom" (`ARCHITECTURE.md` §3.3: "SSH Key Validator:
//! ... matches SSH public keys" — matching, not verifying).

use chrono::{DateTime, Utc};
use common::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshPublicKey {
    pub id: Uuid,
    pub subject: String,
    pub name: String,
    pub key_type: String,
    pub fingerprint: String,
    pub public_key_openssh: String,
    pub created_at: DateTime<Utc>,
    /// `None` for an active key. `list_for_subject`'s own doc says
    /// revoked keys "stay visible so an owner can [see them]" — this
    /// field is what actually lets a caller tell the two apart; before
    /// it existed, `apps/server::ssh_keys::SshKeyResponse` had no way to
    /// carry that distinction either, so a revoked key looked identical
    /// to an active one over the API (found live: `SshKeysPage`'s own
    /// delete button appeared to silently do nothing, since the
    /// "revoked" row kept reappearing in the very next `GET /ssh-keys`
    /// with nothing to mark it different).
    pub revoked_at: Option<DateTime<Utc>>,
}

type Row = (Uuid, String, String, String, String, String, DateTime<Utc>, Option<DateTime<Utc>>);

fn row_to_key(row: Row) -> SshPublicKey {
    SshPublicKey {
        id: row.0,
        subject: row.1,
        name: row.2,
        key_type: row.3,
        fingerprint: row.4,
        public_key_openssh: row.5,
        created_at: row.6,
        revoked_at: row.7,
    }
}

/// Same classification `pat::lookup_error` uses, for the same reason —
/// `IdentityProvider::authenticate_ssh_key`'s stale-cache fallback keys on
/// distinguishing "Postgres is unreachable" from "Postgres gave a real
/// (possibly negative) answer."
fn lookup_error(e: sqlx::Error) -> Error {
    let unavailable = matches!(
        e,
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::WorkerCrashed | sqlx::Error::Tls(_)
    );
    if unavailable {
        Error::Unavailable(format!("failed to look up SSH key: {e}"))
    } else {
        Error::Other(format!("failed to look up SSH key: {e}"))
    }
}

/// Registers a new public key for `subject`. `fingerprint` and
/// `key_type`/`public_key_openssh` are the caller's own responsibility to
/// compute/validate (this module has no OpenSSH-format parsing of its
/// own — `apps/server` already needs `russh::keys` for the SSH server
/// itself, so parsing lives there, not duplicated here).
///
/// Rejects a fingerprint already registered to *anyone* (`UNIQUE` on
/// `ssh_public_key.fingerprint`) — the same key material authenticating
/// as two different subjects would make "who pushed this" unanswerable.
pub async fn register(pool: &PgPool, subject: &str, name: &str, key_type: &str, fingerprint: &str, public_key_openssh: &str) -> Result<SshPublicKey> {
    let id = Uuid::new_v4();
    let row: Row = sqlx::query_as(
        "INSERT INTO ssh_public_key (id, subject, name, key_type, fingerprint, public_key_openssh) VALUES ($1, $2, $3, $4, $5, $6) \
         RETURNING id, subject, name, key_type, fingerprint, public_key_openssh, created_at, revoked_at",
    )
    .bind(id)
    .bind(subject)
    .bind(name)
    .bind(key_type)
    .bind(fingerprint)
    .bind(public_key_openssh)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        if e.as_database_error().and_then(|d| d.constraint()) == Some("ssh_public_key_fingerprint_idx") {
            Error::Conflict("this public key is already registered".to_string())
        } else {
            Error::Other(format!("failed to store SSH public key: {e}"))
        }
    })?;
    Ok(row_to_key(row))
}

/// "List my keys" — every non-revoked and revoked key `subject` has ever
/// registered, newest first (revoked ones stay visible so an owner can
/// confirm a key they meant to remove is really gone, not silently
/// dropped from the list).
pub async fn list_for_subject(pool: &PgPool, subject: &str) -> Result<Vec<SshPublicKey>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, subject, name, key_type, fingerprint, public_key_openssh, created_at, revoked_at \
         FROM ssh_public_key WHERE subject = $1 ORDER BY created_at DESC",
    )
    .bind(subject)
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Other(format!("failed to list SSH public keys: {e}")))?;
    Ok(rows.into_iter().map(row_to_key).collect())
}

/// Revokes immediately — the very next `resolve_by_fingerprint` call
/// rejects it, matching `pat::revoke`'s "no cache/TTL delay" contract.
/// Scoped to `(id, subject)`, doubling as the ownership check: revoking a
/// key that exists but belongs to someone else, or doesn't exist, or is
/// already revoked, is `Error::NotFound` — the same "no oracle for which
/// case" reasoning `pat::verify`'s collapsed error already uses, applied
/// here to "can this caller even see this row."
pub async fn revoke(pool: &PgPool, id: Uuid, subject: &str) -> Result<()> {
    let result = sqlx::query("UPDATE ssh_public_key SET revoked_at = now() WHERE id = $1 AND subject = $2 AND revoked_at IS NULL")
        .bind(id)
        .bind(subject)
        .execute(pool)
        .await
        .map_err(|e| Error::Other(format!("failed to revoke SSH public key: {e}")))?;
    if result.rows_affected() == 0 {
        return Err(Error::NotFound(format!("no SSH public key {id} owned by this caller")));
    }
    Ok(())
}

/// Looks up the subject owning a registered, non-revoked key by
/// fingerprint — what `apps/server`'s SSH server calls *after* `russh`
/// has already cryptographically verified the client holds the matching
/// private key. Returns [`Error::InvalidInput`] for "no such fingerprint"
/// and "revoked" alike (the same anti-oracle collapsing `pat::verify`
/// uses), [`Error::Unavailable`] for a real connection-level failure
/// (see [`lookup_error`]).
pub async fn resolve_by_fingerprint(pool: &PgPool, fingerprint: &str) -> Result<String> {
    let row: Option<(String, Option<DateTime<Utc>>)> = sqlx::query_as("SELECT subject, revoked_at FROM ssh_public_key WHERE fingerprint = $1")
        .bind(fingerprint)
        .fetch_optional(pool)
        .await
        .map_err(lookup_error)?;

    let (subject, revoked_at) = row.ok_or_else(|| Error::InvalidInput("SSH key rejected".to_string()))?;
    if revoked_at.is_some() {
        return Err(Error::InvalidInput("SSH key rejected".to_string()));
    }
    Ok(subject)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_subject() -> String {
        format!("test-subject-{}", Uuid::new_v4().simple())
    }

    fn a_fingerprint() -> String {
        format!("SHA256:{}", Uuid::new_v4().simple())
    }

    #[tokio::test]
    async fn a_registered_key_resolves_to_its_real_owner() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let fingerprint = a_fingerprint();
        register(&pool, &subject, "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA... comment").await.unwrap();

        let resolved = resolve_by_fingerprint(&pool, &fingerprint).await.unwrap();
        assert_eq!(resolved, subject);
    }

    #[tokio::test]
    async fn an_unregistered_fingerprint_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let err = resolve_by_fingerprint(&pool, &a_fingerprint()).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn a_revoked_key_is_rejected_immediately() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let fingerprint = a_fingerprint();
        let key = register(&pool, &subject, "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();
        resolve_by_fingerprint(&pool, &fingerprint).await.expect("should resolve before revocation");

        revoke(&pool, key.id, &subject).await.unwrap();

        let err = resolve_by_fingerprint(&pool, &fingerprint).await.unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }

    #[tokio::test]
    async fn revoking_someone_elses_key_is_not_found_not_a_silent_success() {
        let pool = test_support::ephemeral_db_pool().await;
        let owner = unique_subject();
        let fingerprint = a_fingerprint();
        let key = register(&pool, &owner, "laptop", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();

        let err = revoke(&pool, key.id, "someone-else").await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));

        // Proves the rejected revoke really did nothing -- the key still resolves.
        resolve_by_fingerprint(&pool, &fingerprint).await.expect("an impostor's revoke attempt must not have revoked the real owner's key");
    }

    #[tokio::test]
    async fn revoking_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let err = revoke(&pool, Uuid::new_v4(), &unique_subject()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn the_same_fingerprint_cannot_be_registered_twice() {
        let pool = test_support::ephemeral_db_pool().await;
        let fingerprint = a_fingerprint();
        register(&pool, &unique_subject(), "first", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap();

        let err = register(&pool, &unique_subject(), "second", "ssh-ed25519", &fingerprint, "ssh-ed25519 AAAA...").await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn list_for_subject_returns_only_that_subjects_own_keys_newest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let subject = unique_subject();
        let first = register(&pool, &subject, "first", "ssh-ed25519", &a_fingerprint(), "ssh-ed25519 AAAA...").await.unwrap();
        let second = register(&pool, &subject, "second", "ssh-ed25519", &a_fingerprint(), "ssh-ed25519 AAAA...").await.unwrap();
        register(&pool, &unique_subject(), "someone-elses", "ssh-ed25519", &a_fingerprint(), "ssh-ed25519 AAAA...").await.unwrap();

        let listed = list_for_subject(&pool, &subject).await.unwrap();
        assert_eq!(listed, vec![second, first], "newest first, and scoped to just this subject's own keys");
    }
}
