//! The blocking setting (task 8d-4c, plan §11.5) —
//! `db/changelogs/0051-architecture-conformance-setting.sql`'s own
//! `architecture_conformance_setting` table, a third, deliberately tiny
//! `impl ArchitectureStore` block alongside `store.rs`'s own
//! `architecture.yaml` projection and `deployment_store.rs`'s deployment
//! projection — matching this crate's own "one focused file per concern"
//! convention (see `deployment_store.rs`'s own module doc for the same
//! reasoning applied to its file).
//!
//! **Absence of a row means "not blocking."** [`ArchitectureStore::is_blocking`]
//! returns `false` for a repo that never called [`ArchitectureStore::set_blocking`]
//! — the same safe default the migration's own doc explains (plan §8.3:
//! a first real run against an existing codebase is expected to surface
//! many findings; a blocking-by-default posture would stop every merge
//! the day this feature turns on).

use crate::ArchitectureStore;
use common::{Error, RepoId, Result};

impl ArchitectureStore {
    /// `false` when no row exists yet for `repo_id` — see this module's
    /// own doc for why that's the correct default, not a placeholder.
    pub async fn is_blocking(&self, repo_id: RepoId) -> Result<bool> {
        let blocking: Option<bool> = sqlx::query_scalar("SELECT blocking FROM architecture_conformance_setting WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the architecture conformance blocking setting: {e}")))?;
        Ok(blocking.unwrap_or(false))
    }

    /// Idempotent upsert — the same "the fact is what's true now" shape
    /// `ensure_environment` already uses for its own single-row setting.
    pub async fn set_blocking(&self, repo_id: RepoId, blocking: bool) -> Result<()> {
        sqlx::query(
            "INSERT INTO architecture_conformance_setting (repo_id, blocking) VALUES ($1, $2) \
             ON CONFLICT (repo_id) DO UPDATE SET blocking = EXCLUDED.blocking",
        )
        .bind(repo_id.as_uuid())
        .bind(blocking)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to set the architecture conformance blocking setting: {e}")))?;
        Ok(())
    }

    /// `None` — either no row at all, or a row whose `blocking_kinds`
    /// column is itself `NULL` — means "every kind blocks when
    /// `is_blocking` is on," the same value `0056`'s own migration
    /// comment documents so a pre-migration row (or one that never
    /// opted into per-kind blocking) behaves exactly as it did before
    /// this column existed.
    pub async fn blocking_kinds(&self, repo_id: RepoId) -> Result<Option<Vec<String>>> {
        let row: Option<Option<Vec<String>>> = sqlx::query_scalar("SELECT blocking_kinds FROM architecture_conformance_setting WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the architecture conformance blocking kinds: {e}")))?;
        Ok(row.flatten())
    }

    /// Idempotent upsert, same shape as [`Self::set_blocking`] — a repo
    /// with no prior setting row at all gets one created with
    /// `blocking = false` (the same safe default every other row in
    /// this table already has), so calling this before `set_blocking`
    /// is a real, ordinary order of operations, not a trap.
    pub async fn set_blocking_kinds(&self, repo_id: RepoId, kinds: Option<&[String]>) -> Result<()> {
        sqlx::query(
            "INSERT INTO architecture_conformance_setting (repo_id, blocking, blocking_kinds) VALUES ($1, false, $2) \
             ON CONFLICT (repo_id) DO UPDATE SET blocking_kinds = EXCLUDED.blocking_kinds",
        )
        .bind(repo_id.as_uuid())
        .bind(kinds)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to set the architecture conformance blocking kinds: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_repo() -> (ArchitectureStore, RepoId) {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        (ArchitectureStore::new(pool), repo_id)
    }

    #[tokio::test]
    async fn a_repo_with_no_setting_row_defaults_to_not_blocking() {
        let (store, repo_id) = store_with_repo().await;
        assert!(!store.is_blocking(repo_id).await.unwrap());
    }

    #[tokio::test]
    async fn set_blocking_round_trips_and_is_idempotent() {
        let (store, repo_id) = store_with_repo().await;
        store.set_blocking(repo_id, true).await.unwrap();
        assert!(store.is_blocking(repo_id).await.unwrap());

        // Idempotent, and flips back cleanly -- not an insert-only write.
        store.set_blocking(repo_id, false).await.unwrap();
        assert!(!store.is_blocking(repo_id).await.unwrap());
    }

    #[tokio::test]
    async fn a_repo_with_no_setting_row_or_no_kinds_set_defaults_to_every_kind() {
        let (store, repo_id) = store_with_repo().await;
        assert_eq!(store.blocking_kinds(repo_id).await.unwrap(), None, "no row at all");

        store.set_blocking(repo_id, true).await.unwrap();
        assert_eq!(store.blocking_kinds(repo_id).await.unwrap(), None, "a row exists, but blocking_kinds was never set");
    }

    #[tokio::test]
    async fn blocking_kinds_round_trips_and_is_idempotent() {
        let (store, repo_id) = store_with_repo().await;
        store.set_blocking_kinds(repo_id, Some(&["l2".to_string(), "identity".to_string()])).await.unwrap();
        assert_eq!(store.blocking_kinds(repo_id).await.unwrap(), Some(vec!["l2".to_string(), "identity".to_string()]));

        // Idempotent, and clears back to "every kind" cleanly.
        store.set_blocking_kinds(repo_id, None).await.unwrap();
        assert_eq!(store.blocking_kinds(repo_id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn setting_blocking_kinds_before_blocking_creates_a_row_that_defaults_to_not_blocking() {
        let (store, repo_id) = store_with_repo().await;
        store.set_blocking_kinds(repo_id, Some(&["l3".to_string()])).await.unwrap();
        assert!(!store.is_blocking(repo_id).await.unwrap(), "blocking_kinds alone must not turn blocking on");
        assert_eq!(store.blocking_kinds(repo_id).await.unwrap(), Some(vec!["l3".to_string()]));
    }
}
