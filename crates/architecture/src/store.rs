//! The Postgres projection of a parsed `architecture.yaml` (task 8a-5,
//! `db/changelogs/0047-arch-model.sql`). Owns `arch_source`/
//! `arch_element`/`arch_binding`/`arch_relation` directly, the same
//! "domain-specific table, not routed through `metadata`" convention
//! `crates/intelligence`/`crates/secrets` already established — see
//! either of those crates' own `lib.rs` doc for the precedent, and
//! [`crate::ElementKind`]'s home file for why `arch_binding` is a
//! `{repo, path_glob}` pair rather than the plan's own literally
//! sketched `kind | value` shape.
//!
//! **§9's "reimport by fact, not by monotonicity."** [`ArchitectureStore`]
//! carries no notion of history — [`ArchitectureStore::replace_model`]
//! and [`ArchitectureStore::record_import_error`] both fully replace
//! whatever `arch_source` row exists for a `repo_id`, keyed by `repo_id`
//! alone. A caller's job is to compare the *current* pushed commit sha
//! against [`ArchitectureStore::current_source_sha`] and act on any
//! divergence, forward or backward — this module does not, and should
//! not, try to reconstruct "did the branch move forward or back" itself.

use crate::{ElementKind, Model};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

impl ElementKind {
    fn as_db_str(self) -> &'static str {
        match self {
            ElementKind::System => "system",
            ElementKind::Container => "container",
            ElementKind::Component => "component",
            ElementKind::ExternalSystem => "external_system",
        }
    }
}

#[derive(Clone)]
pub struct ArchitectureStore {
    db_pool: PgPool,
}

impl ArchitectureStore {
    pub fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }

    /// The `source_sha` an `arch_source` row currently reflects (whether
    /// its last import attempt succeeded or not), or `None` if this repo
    /// has never had one. Lets a caller skip re-reading and re-parsing a
    /// blob it already knows is unchanged, without this module having to
    /// know anything about git itself.
    pub async fn current_source_sha(&self, repo_id: RepoId) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT source_sha FROM arch_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the current architecture source_sha: {e}")))
    }

    /// Records that importing `source_sha` for `repo_id` failed to
    /// parse, leaving whatever the previous good projection was (if any)
    /// completely untouched — §8.15/`1a-I2`'s own requirement: a broken
    /// `architecture.yaml` on push is recorded, never a blocked push,
    /// never a wiped model. Upserts `arch_source` even on a repo's
    /// first-ever import (`1a-I7`): the row's mere existence with
    /// `parse_error` set is what distinguishes "declared, currently
    /// broken" from "never declared anything" (no row at all, `1a-I3`).
    pub async fn record_import_error(&self, repo_id: RepoId, org_id: Option<Uuid>, source_sha: &str, error: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO arch_source (repo_id, org_id, source_sha, parse_error, imported_at) \
             VALUES ($1, $2, $3, $4, now()) \
             ON CONFLICT (repo_id) DO UPDATE SET \
                 org_id = EXCLUDED.org_id, source_sha = EXCLUDED.source_sha, \
                 parse_error = EXCLUDED.parse_error, imported_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(org_id)
        .bind(source_sha)
        .bind(error)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record an architecture import error: {e}")))?;
        Ok(())
    }

    /// Replaces the entire projection for `repo_id` with `model`, parsed
    /// from `source_sha` — delete-then-insert in one transaction,
    /// `CodeIntelIndex::index_scip_bytes`'s own discipline, keyed by
    /// `repo_id` alone (not `(repo_id, source_sha)`): there is exactly
    /// one current projection per repo, not one row per historical
    /// commit.
    pub async fn replace_model(&self, repo_id: RepoId, org_id: Option<Uuid>, source_sha: &str, model: &Model) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        sqlx::query(
            "INSERT INTO arch_source (repo_id, org_id, source_sha, last_good_sha, parse_error, imported_at) \
             VALUES ($1, $2, $3, $3, NULL, now()) \
             ON CONFLICT (repo_id) DO UPDATE SET \
                 org_id = EXCLUDED.org_id, source_sha = EXCLUDED.source_sha, \
                 last_good_sha = EXCLUDED.last_good_sha, parse_error = NULL, imported_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(org_id)
        .bind(source_sha)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to upsert arch_source: {e}")))?;

        // `arch_element`'s own FK is `ON DELETE CASCADE` from
        // `arch_source`, but this row survives every replace (only its
        // columns change above), so the element/binding tree needs its
        // own explicit clear — `arch_binding` cascades from
        // `arch_element` in turn, `arch_relation` doesn't reference an
        // element row at all (by name, not by id) so it's cleared
        // separately.
        sqlx::query("DELETE FROM arch_element WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous element tree: {e}"))
        })?;
        sqlx::query("DELETE FROM arch_relation WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous relations: {e}"))
        })?;

        // `model.elements` is already in DFS order (parent before every
        // child — `parser::flatten_elements`'s own contract), so each
        // element's parent id is already known by the time it's needed;
        // no second pass to backfill `parent_id` after the fact.
        let mut name_to_id: HashMap<&str, Uuid> = HashMap::new();
        for element in &model.elements {
            let id = Uuid::new_v4();
            let parent_id = element.parent.as_deref().and_then(|p| name_to_id.get(p).copied());
            sqlx::query("INSERT INTO arch_element (id, repo_id, name, kind, parent_id) VALUES ($1, $2, $3, $4, $5)")
                .bind(id)
                .bind(repo_id.as_uuid())
                .bind(&element.name)
                .bind(element.kind.as_db_str())
                .bind(parent_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert element {}: {e}", element.name)))?;
            name_to_id.insert(&element.name, id);

            for binding in &element.bindings {
                sqlx::query("INSERT INTO arch_binding (id, element_id, repo, path_glob) VALUES ($1, $2, $3, $4)")
                    .bind(Uuid::new_v4())
                    .bind(id)
                    .bind(&binding.repo)
                    .bind(&binding.path_glob)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to insert a binding for {}: {e}", element.name)))?;
            }
        }

        for relation in &model.relations {
            sqlx::query("INSERT INTO arch_relation (id, repo_id, from_name, to_name, kind) VALUES ($1, $2, $3, $4, $5)")
                .bind(Uuid::new_v4())
                .bind(repo_id.as_uuid())
                .bind(&relation.from)
                .bind(&relation.to)
                .bind(&relation.kind)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert relation {}->{}: {e}", relation.from, relation.to)))?;
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the architecture import: {e}")))?;
        Ok(())
    }

    /// Removes the entire declared model for `repo_id` — the honest
    /// response to `architecture.yaml` disappearing from the default
    /// branch (deleted, or the file itself renamed away): §9's "fact,
    /// not history" cuts both ways, an absent file is as much a fact as
    /// a present one, and leaving the row would otherwise let a stale
    /// projection survive forever with nothing left to ever correct it.
    pub async fn clear(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM arch_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to clear the architecture projection: {e}")))?;
        Ok(())
    }
}

