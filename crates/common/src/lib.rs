//! Shared, dependency-free primitives for the Enterprise Git Platform workspace.
//!
//! Phase 0 kept this crate intentionally tiny — it existed so `apps/server`
//! had something real to depend on from the very first commit, per the
//! "one binary depending on a real crate, not a stub" rule in
//! `IMPLEMENTATION_PRINCIPLES.md`. P1-1 grows it into what `ARCHITECTURE.md`
//! §7 always described it as: errors + ids shared by every trait crate.

pub mod error;
pub mod ids;
pub mod stale_cache;
pub mod task_dependencies;
pub mod test_regions;

pub use error::{Error, Result};
pub use ids::{Oid, OrgId, OrgSlug, RepoId, RepoPath, SecretId};
pub use stale_cache::StaleWhileErrorCache;

/// Human-readable platform name, used in startup banners and `/healthz`.
pub fn platform_name() -> &'static str {
    "EGP"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_name_is_stable() {
        assert_eq!(platform_name(), "EGP");
    }

    #[test]
    fn platform_name_is_egp() {
        assert_eq!(platform_name(), "EGP");
    }
}
