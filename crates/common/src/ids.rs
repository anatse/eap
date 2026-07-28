//! Shared identifier newtypes (`ARCHITECTURE.md` §7). Kept in `common`
//! because `RepoId` crosses every trait crate boundary (`GitBackend`,
//! `RepositoryStorage`, `MetadataRepository` all key on it) — a plain
//! `String`/`Uuid` at each of those boundaries would let any caller pass
//! an unvalidated one through.

use crate::error::{Error, Result};
use std::fmt;

/// The opaque, stable repository identifier (`ARCHITECTURE.md` §4.12's
/// shard key) — the Postgres primary key (`repository.id`), never derived
/// from anything human-typed. `Copy` because it's a plain `Uuid` wrapper,
/// same shape as [`SecretId`].
///
/// **PFIX-1 (Phase FIX, Finding 2):** originally a validated slug — that
/// broke the moment two orgs needed to each own a repo named `platform`
/// (P1-4), and it was never actually the same thing as `Repository::id`
/// (a real Postgres UUID) despite both claiming to identify a repo. Now
/// `RepoId` *is* that UUID — renaming or moving a repo (changing its
/// [`RepoPath`]) is a metadata-only operation that never touches this
/// value or the on-disk path derived from it (`RepositoryStorage::repo_dir`,
/// hashed by UUID as of PFIX-2). See `tasks/phase-fix-context.md`, Finding 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RepoId(uuid::Uuid);

impl RepoId {
    pub fn new(id: uuid::Uuid) -> Self {
        Self(id)
    }

    /// Mints a fresh id for a newly created repository.
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4())
    }

    pub fn as_uuid(&self) -> uuid::Uuid {
        self.0
    }
}

impl fmt::Display for RepoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A validated, slash-separated, human-facing repository path — what
/// `RepoId` used to be before PFIX-1 split "stable identity" from
/// "human-typed address." Each `/`-separated segment must be non-empty and
/// `[A-Za-z0-9_-]` only (same character class the old `RepoId` enforced) —
/// so today's single-segment slugs (`"my-repo"`) are still valid paths
/// unchanged, and a future org-scoped path (`"acme/platform/backend"`,
/// P1-4) is expressible without a second validation pass. Resolved to a
/// [`RepoId`] via `MetadataRepository::resolve_path` — nothing outside
/// `metadata` ever needs to look one up by hand.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoPath(String);

impl RepoPath {
    pub fn new(path: impl Into<String>) -> Result<Self> {
        let path = path.into();
        let valid = !path.is_empty()
            && path.split('/').all(|segment| {
                !segment.is_empty()
                    && segment.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            });
        if !valid {
            return Err(Error::InvalidInput(format!(
                "repo path must be non-empty, `/`-separated segments of [A-Za-z0-9_-], got {path:?}"
            )));
        }
        Ok(Self(path))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The stable, opaque identifier for a node in the org tree
/// (`ARCHITECTURE.md` §4.4a) — the Postgres primary key (`organization.id`).
/// Same shape and reasoning as [`RepoId`]: moving or renaming an org
/// (changing its [`OrgSlug`] or parent) never touches this value, only the
/// materialized `ltree` `path` derived from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OrgId(uuid::Uuid);

impl OrgId {
    pub fn new(id: uuid::Uuid) -> Self {
        Self(id)
    }

    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4())
    }

    pub fn as_uuid(&self) -> uuid::Uuid {
        self.0
    }
}

impl fmt::Display for OrgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// One level of an org tree path — what Postgres `ltree` calls a *label*.
/// Deliberately **not** the same character class as [`RepoPath`]'s segments:
/// `ltree` labels only permit `[A-Za-z0-9_]` (no `-`), since the label is
/// concatenated with dots into the materialized `path` column
/// (`ARCHITECTURE.md` §4.4a's `acme.platform.backend` example) and that's
/// `ltree`'s own wire format, not ours to relax. An org's free-text display
/// `name` is separate and unvalidated beyond non-empty — `slug` is what the
/// path-maintenance trigger actually concatenates, so it alone needs the
/// restricted charset and (enforced in schema, not here) sibling
/// uniqueness.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OrgSlug(String);

impl OrgSlug {
    pub fn new(slug: impl Into<String>) -> Result<Self> {
        let slug = slug.into();
        let valid = !slug.is_empty() && slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(Error::InvalidInput(format!(
                "org slug must be non-empty [A-Za-z0-9_] (ltree label charset, no '-'), got {slug:?}"
            )));
        }
        Ok(Self(slug))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OrgSlug {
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
    fn repo_id_round_trips_through_display() {
        let uuid = uuid::Uuid::new_v4();
        let id = RepoId::new(uuid);
        assert_eq!(id.as_uuid(), uuid);
        assert_eq!(id.to_string(), uuid.to_string());
    }

    #[test]
    fn repo_id_generate_produces_distinct_ids() {
        assert_ne!(RepoId::generate(), RepoId::generate());
    }

    #[test]
    fn repo_path_accepts_alphanumeric_dash_underscore() {
        assert!(RepoPath::new("my-repo_1").is_ok());
    }

    #[test]
    fn repo_path_accepts_multi_segment_paths() {
        assert!(RepoPath::new("acme/platform/backend").is_ok());
    }

    #[test]
    fn repo_path_rejects_empty() {
        assert!(RepoPath::new("").is_err());
    }

    #[test]
    fn repo_path_rejects_path_traversal_characters() {
        assert!(RepoPath::new("../etc/passwd").is_err());
        assert!(RepoPath::new("a//b").is_err());
    }

    #[test]
    fn org_id_round_trips_through_display() {
        let uuid = uuid::Uuid::new_v4();
        let id = OrgId::new(uuid);
        assert_eq!(id.as_uuid(), uuid);
        assert_eq!(id.to_string(), uuid.to_string());
    }

    #[test]
    fn org_id_generate_produces_distinct_ids() {
        assert_ne!(OrgId::generate(), OrgId::generate());
    }

    #[test]
    fn org_slug_accepts_alphanumeric_and_underscore() {
        assert!(OrgSlug::new("acme_platform1").is_ok());
    }

    #[test]
    fn org_slug_rejects_hyphens_and_other_non_ltree_label_characters() {
        // Unlike `RepoPath`, `-` is not valid here — it's not a legal ltree
        // label character, and `slug` is concatenated directly into the
        // materialized `path` column.
        assert!(OrgSlug::new("acme-platform").is_err());
        assert!(OrgSlug::new("acme.platform").is_err());
        assert!(OrgSlug::new("acme/platform").is_err());
        assert!(OrgSlug::new("").is_err());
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
