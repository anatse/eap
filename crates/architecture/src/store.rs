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

use crate::{Binding, Element, ElementKind, Model, Relation};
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

    /// The inverse of [`ElementKind::as_db_str`] — every value this ever
    /// needs to parse back was written by `as_db_str` itself in the same
    /// migration's own column, so an unrecognized string here means the
    /// schema and this match fell out of sync, not a real runtime input
    /// to validate defensively against.
    fn from_db_str(raw: &str) -> ElementKind {
        match raw {
            "system" => ElementKind::System,
            "container" => ElementKind::Container,
            "component" => ElementKind::Component,
            "external_system" => ElementKind::ExternalSystem,
            other => unreachable!("arch_element.kind {other:?} was never written by ElementKind::as_db_str"),
        }
    }
}

/// The full stored projection for one repo's `architecture.yaml`, as
/// [`ArchitectureStore::get_model`] read it back — `arch_source`'s own
/// metadata plus the reconstructed [`Model`]. A caller (task 8a-7's own
/// REST route) reads `parse_error`/`last_good_sha` to tell "healthy" from
/// "declared but currently broken" apart, the same three-state
/// distinction `arch_source`'s own migration comment documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredModel {
    pub org_id: Option<Uuid>,
    pub source_sha: String,
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
    pub model: Model,
}

#[derive(Clone)]
pub struct ArchitectureStore {
    /// `pub(crate)` rather than private — `deployment_store.rs`'s own
    /// `impl ArchitectureStore` block (a second file, same struct, `8c-4`)
    /// needs it too; both live in this one crate, so there's no real
    /// encapsulation this buys by staying field-private one file over.
    pub(crate) db_pool: PgPool,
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

        // `arch_element` rows are *upserted* by `(repo_id, name)`, not
        // blindly deleted and reinserted with a fresh id — `deployment_unit`
        // (`8c-4`) holds a real FK to `arch_element.id`, and a fresh id on
        // every reimport would cascade-delete every deployment unit on
        // every single push, even one that never touched an element's own
        // data (found for real: `an_unparseable_inventory_leaves_the_
        // previous_deployment_units_and_records_the_error` failed under
        // this original delete-then-insert scheme, because the *inventory*
        // push alone still re-runs this whole function and was wiping
        // `deployment_unit` out from under itself via the cascade). Only
        // elements that no longer exist in the new model are deleted;
        // everything else keeps its id across a reimport.
        let new_names: Vec<&str> = model.elements.iter().map(|e| e.name.as_str()).collect();
        let new_stable_ids: Vec<&str> = model.elements.iter().filter_map(|e| e.stable_id.as_deref()).collect();
        sqlx::query("DELETE FROM arch_element WHERE repo_id = $1 AND NOT (name = ANY($2) OR COALESCE(stable_id = ANY($3), false))")
            .bind(repo_id.as_uuid())
            .bind(&new_names as &[&str])
            .bind(&new_stable_ids as &[&str])
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to clear elements no longer in the model: {e}")))?;
        sqlx::query("DELETE FROM arch_relation WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous relations: {e}"))
        })?;

        // `model.elements` is already in DFS order (parent before every
        // child — `parser::flatten_elements`'s own contract), so each
        // element's parent id is already known by the time it's needed;
        // no second pass to backfill `parent_id` after the fact.
        let mut name_to_id: HashMap<&str, Uuid> = HashMap::new();
        for element in &model.elements {
            let parent_id = element.parent.as_deref().and_then(|p| name_to_id.get(p).copied());
            // An explicit stable ID is the rename-safe lookup key. The
            // legacy branch retains the old `(repo_id, name)` behavior for
            // models that have not opted into 8h yet.
            let id: Uuid = if let Some(stable_id) = element.stable_id.as_deref() {
                if let Some(id) = sqlx::query_scalar::<_, Uuid>("SELECT id FROM arch_element WHERE repo_id = $1 AND stable_id = $2")
                    .bind(repo_id.as_uuid())
                    .bind(stable_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to find stable architecture element {}: {e}", stable_id)))?
                {
                    sqlx::query("UPDATE arch_element SET name = $1, kind = $2, parent_id = $3 WHERE id = $4")
                        .bind(&element.name)
                        .bind(element.kind.as_db_str())
                        .bind(parent_id)
                        .bind(id)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| Error::Other(format!("failed to update element {}: {e}", element.name)))?;
                    id
                } else {
                    sqlx::query_scalar(
                        "INSERT INTO arch_element (id, repo_id, name, kind, parent_id, stable_id) VALUES ($1, $2, $3, $4, $5, $6) \
                         ON CONFLICT (repo_id, name) DO UPDATE SET kind = EXCLUDED.kind, parent_id = EXCLUDED.parent_id, stable_id = EXCLUDED.stable_id \
                         RETURNING id",
                    )
                    .bind(Uuid::new_v4())
                    .bind(repo_id.as_uuid())
                    .bind(&element.name)
                    .bind(element.kind.as_db_str())
                    .bind(parent_id)
                    .bind(stable_id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to insert element {}: {e}", element.name)))?
                }
            } else {
                sqlx::query_scalar(
                    "INSERT INTO arch_element (id, repo_id, name, kind, parent_id) VALUES ($1, $2, $3, $4, $5) \
                     ON CONFLICT (repo_id, name) DO UPDATE SET kind = EXCLUDED.kind, parent_id = EXCLUDED.parent_id \
                     RETURNING id",
                )
                .bind(Uuid::new_v4())
                .bind(repo_id.as_uuid())
                .bind(&element.name)
                .bind(element.kind.as_db_str())
                .bind(parent_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to upsert element {}: {e}", element.name)))?
            };
            name_to_id.insert(&element.name, id);

            // Bindings have no external FK depending on their own id, so
            // a full per-element delete-then-insert is still the simplest
            // correct approach here — nothing references `arch_binding.id`.
            sqlx::query("DELETE FROM arch_binding WHERE element_id = $1").bind(id).execute(&mut *tx).await.map_err(|e| {
                Error::Other(format!("failed to clear previous bindings for {}: {e}", element.name))
            })?;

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
            sqlx::query("INSERT INTO arch_relation (id, repo_id, from_name, to_name, kind, protocol, port, data) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
                .bind(Uuid::new_v4())
                .bind(repo_id.as_uuid())
                .bind(&relation.from)
                .bind(&relation.to)
                .bind(&relation.kind)
                .bind(&relation.protocol)
                .bind(&relation.port)
                .bind(&relation.data)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert relation {}->{}: {e}", relation.from, relation.to)))?;
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the architecture import: {e}")))?;
        Ok(())
    }

    /// Reads back the stored projection for `repo_id`, or `None` if this
    /// repo has never declared an `architecture.yaml` at all (`1a-I3`'s
    /// own "absence, not an error" state — the caller, not this method,
    /// decides what that means for a REST response). Returns `Some` even
    /// when `parse_error` is set: a first-ever import that failed to
    /// parse (`1a-I7`) still has a real row, `elements`/`relations` just
    /// come back empty in that case, reflecting the schema honestly
    /// rather than hiding the distinction one layer down.
    pub async fn get_model(&self, repo_id: RepoId) -> Result<Option<StoredModel>> {
        let Some((org_id, source_sha, last_good_sha, parse_error)) = sqlx::query_as::<_, (Option<Uuid>, String, Option<String>, Option<String>)>(
            "SELECT org_id, source_sha, last_good_sha, parse_error FROM arch_source WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read arch_source: {e}")))?
        else {
            return Ok(None);
        };

        type ElementRow = (Uuid, String, String, Option<Uuid>, Option<String>);
        let element_rows: Vec<ElementRow> =
            sqlx::query_as("SELECT id, name, kind, parent_id, stable_id FROM arch_element WHERE repo_id = $1 ORDER BY name")
                .bind(repo_id.as_uuid())
                .fetch_all(&self.db_pool)
                .await
                .map_err(|e| Error::Other(format!("failed to read arch_element: {e}")))?;

        let id_to_name: HashMap<Uuid, String> = element_rows.iter().map(|(id, name, ..)| (*id, name.clone())).collect();

        let binding_rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            "SELECT b.element_id, b.repo, b.path_glob FROM arch_binding b \
             JOIN arch_element e ON e.id = b.element_id WHERE e.repo_id = $1 ORDER BY b.repo",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read arch_binding: {e}")))?;
        let mut bindings_by_element: HashMap<Uuid, Vec<Binding>> = HashMap::new();
        for (element_id, repo, path_glob) in binding_rows {
            bindings_by_element.entry(element_id).or_default().push(Binding { repo, path_glob });
        }

        let elements = element_rows
            .into_iter()
            .map(|(id, name, kind, parent_id, stable_id)| Element {
                stable_id,
                parent: parent_id.and_then(|p| id_to_name.get(&p).cloned()),
                kind: ElementKind::from_db_str(&kind),
                bindings: bindings_by_element.remove(&id).unwrap_or_default(),
                name,
            })
            .collect();

        let relations = sqlx::query_as::<_, (String, String, Option<String>, Option<String>, Option<String>, Option<String>)>(
            "SELECT from_name, to_name, kind, protocol, port, data FROM arch_relation WHERE repo_id = $1 ORDER BY from_name, to_name",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read arch_relation: {e}")))?
        .into_iter()
        .map(|(from, to, kind, protocol, port, data)| Relation { from, to, kind, protocol, port, data })
        .collect();

        // `environments:` declarations are a parse-time input to 8c-5's
        // own import step (which inventory file to read where), not part
        // of this store's own round-trip contract -- `replace_model`
        // never persists them into `arch_element`-family tables, so
        // there is nothing to read back here. The real, persisted
        // `environment`/`deployment_unit` concept (8c-4) is a separate
        // set of rows and a separate accessor once that row starts.
        Ok(Some(StoredModel { org_id, source_sha, last_good_sha, parse_error, model: Model { elements, relations, environments: vec![] } }))
    }

    /// Removes the entire declared model for `repo_id` — the honest
    /// response to `architecture.yaml` disappearing from the default
    /// branch (deleted, or the file itself renamed away): §9's "fact,
    /// not history" cuts both ways, an absent file is as much a fact as
    /// a present one, and leaving the row would otherwise let a stale
    /// projection survive forever with nothing left to ever correct it.
    /// Task 8d-4b (plan §8.19): every repo with an `arch_source` row at
    /// all — including one whose only import ever failed to parse
    /// (`last_good_sha IS NULL`, `1a-I7`'s own state) — what 8d-4e's
    /// periodic sweep enumerates to decide which repos to visit. Policy
    /// about what a broken-parse repo's own sweep visit should *do* is
    /// deliberately left to that caller, not decided here: this store
    /// layer only ever answers "does a declared source exist," the same
    /// separation [`Self::get_model`] already keeps between "the row
    /// exists" and "the row is currently healthy."
    pub async fn list_repos_with_model(&self) -> Result<Vec<RepoId>> {
        let ids: Vec<Uuid> = sqlx::query_scalar("SELECT repo_id FROM arch_source ORDER BY repo_id")
            .fetch_all(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to list repos with an architecture source: {e}")))?;
        Ok(ids.into_iter().map(RepoId::new).collect())
    }

    pub async fn clear(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM arch_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to clear the architecture projection: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementKind;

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

    /// Task 8d-4b: a repo with no `arch_source` row at all is absent from
    /// the list; a repo whose only import ever *failed* to parse
    /// (`replace_model` never ran, only `record_import_error`) still
    /// counts, because this method deliberately answers "does a source
    /// exist," not "is it currently healthy" — see this method's own doc.
    #[tokio::test]
    async fn list_repos_with_model_includes_a_repo_whose_only_import_failed_to_parse() {
        let (store, repo_with_good_model) = store_with_repo().await;
        let repo_with_only_error = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_with_only_error.as_uuid())
            .bind(format!("repo-{repo_with_only_error}"))
            .bind(format!("/tmp/{repo_with_only_error}"))
            .execute(&store.db_pool)
            .await
            .unwrap();
        let repo_with_no_source = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_with_no_source.as_uuid())
            .bind(format!("repo-{repo_with_no_source}"))
            .bind(format!("/tmp/{repo_with_no_source}"))
            .execute(&store.db_pool)
            .await
            .unwrap();

        store.replace_model(repo_with_good_model, None, "sha-good", &Model { elements: vec![], relations: vec![], environments: vec![] }).await.unwrap();
        store.record_import_error(repo_with_only_error, None, "sha-bad", "syntax error").await.unwrap();

        let listed = store.list_repos_with_model().await.unwrap();
        assert!(listed.contains(&repo_with_good_model));
        assert!(listed.contains(&repo_with_only_error), "a permanently-broken parse still has a real arch_source row");
        assert!(!listed.contains(&repo_with_no_source));
    }

    #[tokio::test]
    async fn get_model_on_a_repo_that_never_declared_one_is_none() {
        let (store, repo_id) = store_with_repo().await;
        assert!(store.get_model(repo_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn get_model_round_trips_a_replaced_model_exactly() {
        let (store, repo_id) = store_with_repo().await;
        let org_id = Uuid::new_v4();
        let model = Model {
            elements: vec![
                Element { stable_id: None, name: "Billing".to_string(), kind: ElementKind::Container, parent: None, bindings: vec![Binding { repo: "billing-api".to_string(), path_glob: Some("src/charge/**".to_string()) }] },
                Element { stable_id: None, name: "ChargeHandler".to_string(), kind: ElementKind::Component, parent: Some("Billing".to_string()), bindings: vec![] },
            ],
            relations: vec![Relation {
                from: "Billing".to_string(),
                to: "ChargeHandler".to_string(),
                kind: Some("contains".to_string()),
                protocol: Some("in-process".to_string()),
                port: None,
                data: Some("charge requests".to_string()),
            }],
            environments: vec![],
        };
        store.replace_model(repo_id, Some(org_id), "sha1", &model).await.unwrap();

        let stored = store.get_model(repo_id).await.unwrap().expect("a row must exist after replace_model");
        assert_eq!(stored.org_id, Some(org_id));
        assert_eq!(stored.source_sha, "sha1");
        assert_eq!(stored.last_good_sha, Some("sha1".to_string()));
        assert!(stored.parse_error.is_none());
        assert_eq!(stored.model, model, "a round trip through Postgres must reproduce the exact model that was stored");
    }

    #[tokio::test]
    async fn an_explicit_stable_id_preserves_the_internal_element_row_across_a_rename() {
        let (store, repo_id) = store_with_repo().await;
        let first = Model {
            elements: vec![Element {
                stable_id: Some("ARCH-BILLING".to_string()),
                name: "Billing API".to_string(),
                kind: ElementKind::Container,
                parent: None,
                bindings: vec![],
            }],
            relations: vec![],
            environments: vec![],
        };
        store.replace_model(repo_id, None, "sha1", &first).await.unwrap();
        let first_row: Uuid = sqlx::query_scalar("SELECT id FROM arch_element WHERE repo_id = $1 AND stable_id = $2")
            .bind(repo_id.as_uuid())
            .bind("ARCH-BILLING")
            .fetch_one(&store.db_pool)
            .await
            .unwrap();

        let renamed = Model {
            elements: vec![Element { name: "Payments API".to_string(), ..first.elements[0].clone() }],
            ..first
        };
        store.replace_model(repo_id, None, "sha2", &renamed).await.unwrap();
        let stored = store.get_model(repo_id).await.unwrap().unwrap();
        let second_row: Uuid = sqlx::query_scalar("SELECT id FROM arch_element WHERE repo_id = $1 AND stable_id = $2")
            .bind(repo_id.as_uuid())
            .bind("ARCH-BILLING")
            .fetch_one(&store.db_pool)
            .await
            .unwrap();

        assert_eq!(first_row, second_row, "stable IDs must preserve the row identity across a display-name rename");
        assert_eq!(stored.model.elements[0].name, "Payments API");
        assert_eq!(stored.model.elements[0].stable_id.as_deref(), Some("ARCH-BILLING"));
    }

    #[tokio::test]
    async fn get_model_on_a_first_ever_failed_import_reports_no_elements_but_a_real_row() {
        let (store, repo_id) = store_with_repo().await;
        store.record_import_error(repo_id, None, "bad-sha", "syntax error").await.unwrap();

        let stored = store.get_model(repo_id).await.unwrap().expect("a first-ever failed import still leaves a row -- 1a-I7");
        assert_eq!(stored.source_sha, "bad-sha");
        assert!(stored.last_good_sha.is_none());
        assert_eq!(stored.parse_error, Some("syntax error".to_string()));
        assert!(stored.model.elements.is_empty());
        assert!(stored.model.relations.is_empty());
    }
}
