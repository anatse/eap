//! Shared, dependency-free primitives for the Enterprise Git Platform workspace.
//!
//! Phase 0 keeps this crate intentionally tiny — it exists so `apps/server`
//! has something real to depend on from the very first commit, per the
//! "one binary depending on a real crate, not a stub" rule in
//! `IMPLEMENTATION_PRINCIPLES.md`. It grows (errors, ids, tracing setup —
//! see `ARCHITECTURE.md` §7 workspace layout) as later phases need it.

/// Human-readable platform name, used in startup banners and `/healthz`.
pub fn platform_name() -> &'static str {
    "Enterprise Git Platform"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_name_is_stable() {
        assert_eq!(platform_name(), "Enterprise Git Platform");
    }
}
