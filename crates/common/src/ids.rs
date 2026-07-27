//! Shared identifier newtypes (`ARCHITECTURE.md` §7). Kept in `common`
//! because `RepoId` crosses every trait crate boundary (`GitBackend`,
//! `RepositoryStorage`, `MetadataRepository` all key on it) — a plain
//! `String` at each of those boundaries would let any caller pass an
//! unvalidated one through.

use crate::error::{Error, Result};
use std::fmt;

/// A validated, URL-safe repository identifier — what Phase 0 called
/// `slug` (`apps/server/src/repos.rs`'s `is_valid_slug`, moved here since
/// every trait crate now shares the same invariant): non-empty,
/// `[A-Za-z0-9_-]` only.
///
/// This is **not** the Postgres primary key (`Repository::id`, an opaque
/// `Uuid` assigned at creation) — it's the human-facing identifier
/// `GitBackend`/`RepositoryStorage` resolve directly into an on-disk path,
/// and the one git clients address over HTTP today.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoId(String);

impl RepoId {
    pub fn new(slug: impl Into<String>) -> Result<Self> {
        let slug = slug.into();
        if slug.is_empty() || !slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(Error::InvalidInput(format!(
                "repo id must be non-empty and contain only [A-Za-z0-9_-], got {slug:?}"
            )));
        }
        Ok(Self(slug))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An opaque handle a caller resolves through `SecretStore` (§4.10) — never
/// the secret's plaintext, never even a hint at what the secret is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SecretId(uuid::Uuid);

impl SecretId {
    pub fn new(id: uuid::Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(&self) -> uuid::Uuid {
        self.0
    }
}

impl fmt::Display for SecretId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A git object id — hex SHA (SHA-1 today; §6 leaves room for SHA-256).
/// Shared between `git` and `metadata` (`MetadataRepository::cas_update_ref`
/// references a ref's old/new `Oid` without needing to know anything about
/// packs or objects) — the same reasoning that put `RepoId` in `common`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Oid(String);

impl Oid {
    pub fn new(hex: impl Into<String>) -> Result<Self> {
        let hex = hex.into();
        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::InvalidInput(format!("oid must be non-empty hex, got {hex:?}")));
        }
        Ok(Self(hex))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_id_accepts_alphanumeric_dash_underscore() {
        assert!(RepoId::new("my-repo_1").is_ok());
    }

    #[test]
    fn repo_id_rejects_empty() {
        assert!(RepoId::new("").is_err());
    }

    #[test]
    fn repo_id_rejects_path_traversal_characters() {
        assert!(RepoId::new("../etc/passwd").is_err());
        assert!(RepoId::new("a/b").is_err());
    }

    #[test]
    fn secret_id_round_trips_through_display() {
        let uuid = uuid::Uuid::new_v4();
        let id = SecretId::new(uuid);
        assert_eq!(id.as_uuid(), uuid);
        assert_eq!(id.to_string(), uuid.to_string());
    }

    #[test]
    fn oid_accepts_hex_and_rejects_non_hex() {
        assert!(Oid::new("deadbeef").is_ok());
        assert!(Oid::new("not-hex!").is_err());
        assert!(Oid::new("").is_err());
    }
}
