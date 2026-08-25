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
}
