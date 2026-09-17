//! The Postgres projection of one environment's inventory (task 8c-4,
//! `db/changelogs/0048-arch-deployment.sql`) — `environment`/
//! `deployment_unit`, alongside `store.rs`'s own `architecture.yaml`
//! projection on the same [`ArchitectureStore`] (a separate `impl` block
//! in this file rather than growing `store.rs` further, matching this
//! crate's own "one focused file per concern" convention —
//! `parser.rs`/`diagram.rs`/`address.rs`/`inventory.rs` each already
//! split the same way).
//!
//! **`environment` is project-scoped (`org_id`), `deployment_unit` is
//! repo-scoped through `element_id`'s own FK to `arch_element`** — the
//! plan's own schema sketch (§2), reusing `arch_element`'s existing
//! `(repo_id, name)` uniqueness rather than inventing a second element
//! identity.
//!
//! **An inventory entry naming an element this repo's own projection
//! doesn't have is silently skipped, not an import error** — plan §4's
//! own finding-type table lists exactly this ("inventory has a service
//! the model doesn't") as a real `8d` finding, "Расхождение стендов" —
//! failing the whole import over it would throw away every other real
//! entry in the same file for a fact the system is *supposed* to
//! eventually surface, not reject.

use crate::{ArchitectureStore, DeploymentBinding, InventoryEntry};
use common::{Error, RepoId, Result};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSource {
    Inventory,
    Cd,
}

impl VersionSource {
    fn as_db_str(self) -> &'static str {
        match self {
            VersionSource::Inventory => "inventory",
            VersionSource::Cd => "cd",
        }
    }

    /// The inverse of [`VersionSource::as_db_str`] — see
    /// `store.rs::ElementKind::from_db_str`'s own doc for why an
    /// unrecognized value here means the schema and this match fell out
    /// of sync, not a real runtime input to validate defensively
    /// against.
    fn from_db_str(raw: &str) -> VersionSource {
        match raw {
            "inventory" => VersionSource::Inventory,
            "cd" => VersionSource::Cd,
            other => unreachable!("deployment_unit.version_source {other:?} was never written by VersionSource::as_db_str"),
        }
    }
}

/// `(element, environment, address, deployed_version, version_source,
/// inventory_ref, config_digest)`.
type DeploymentUnitRow = (String, String, Option<String>, Option<String>, Option<String>, String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDeploymentUnit {
    pub element: String,
    pub environment: String,
    pub address: Option<String>,
    pub deployed_version: Option<String>,
    pub version_source: Option<VersionSource>,
    pub inventory_ref: String,
    pub config_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDeploymentBinding {
    pub source_ref: String,
    pub binding: DeploymentBinding,
}

impl ArchitectureStore {
    pub async fn replace_deployment_binding(
        &self,
        environment_id: Uuid,
        declaring_repo_id: RepoId,
        binding: Option<&DeploymentBinding>,
        source_ref: &str,
    ) -> Result<()> {
        sqlx::query("DELETE FROM environment_deployment_binding WHERE environment_id = $1 AND declaring_repo_id = $2")
            .bind(environment_id)
            .bind(declaring_repo_id.as_uuid())
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to clear deployment binding: {e}")))?;
        if let Some(binding) = binding {
            let json = serde_json::to_value(binding).map_err(|e| Error::Other(format!("failed to encode deployment binding: {e}")))?;
            sqlx::query("INSERT INTO environment_deployment_binding (environment_id, declaring_repo_id, source_ref, binding) VALUES ($1, $2, $3, $4)")
                .bind(environment_id)
                .bind(declaring_repo_id.as_uuid())
                .bind(source_ref)
                .bind(json)
                .execute(&self.db_pool)
                .await
                .map_err(|e| Error::Other(format!("failed to store deployment binding: {e}")))?;
        }
        Ok(())
    }

    pub async fn get_deployment_bindings_for_repo(&self, repo_id: RepoId) -> Result<Vec<(String, StoredDeploymentBinding)>> {
        let rows: Vec<(String, String, serde_json::Value)> = sqlx::query_as(
            "SELECT env.name, b.source_ref, b.binding
             FROM environment_deployment_binding b
             JOIN environment env ON env.id = b.environment_id
             WHERE b.declaring_repo_id = $1
             ORDER BY env.name",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read deployment bindings: {e}")))?;
        rows.into_iter()
            .map(|(name, source_ref, binding)| {
                serde_json::from_value(binding)
                    .map(|binding| (name, StoredDeploymentBinding { source_ref, binding }))
                    .map_err(|e| Error::Other(format!("stored deployment binding is invalid: {e}")))
            })
            .collect()
    }

    /// Upserts the `environment` row for `(org_id, name)`, idempotently
    /// — called once per declared environment on every import (`8c-5`),
    /// the same "the fact is what's true now" posture `replace_model`
    /// already takes, applied to a row with no content to actually
    /// change (an environment is just its own name).
    pub async fn ensure_environment(&self, org_id: Uuid, name: &str) -> Result<Uuid> {
        sqlx::query_scalar(
            "INSERT INTO environment (id, org_id, name) VALUES ($1, $2, $3) \
             ON CONFLICT (org_id, name) DO UPDATE SET name = EXCLUDED.name \
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(org_id)
        .bind(name)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to upsert environment {name:?}: {e}")))
    }

    /// Replaces every `deployment_unit` row this repo's own elements have
    /// on `environment_id` — delete-then-insert scoped to *this*
    /// environment alone (`2-E1`: two stands for the same element are
    /// two independent rows, and re-importing one must never touch the
    /// other).
    pub async fn replace_deployment_units(
        &self,
        repo_id: RepoId,
        environment_id: Uuid,
        entries: &[InventoryEntry],
        inventory_ref: &str,
        config_digest: &str,
    ) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        sqlx::query(
            "DELETE FROM deployment_unit WHERE environment_id = $1 \
             AND element_id IN (SELECT id FROM arch_element WHERE repo_id = $2)",
        )
        .bind(environment_id)
        .bind(repo_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to clear the previous deployment units: {e}")))?;

        // 8d-4a: `deployment_reference` rides the same import, the same
        // transaction, and the same "scoped to this environment alone"
        // replace discipline as `deployment_unit` itself -- one entry's
        // own `element`/`address`/`version` and its own `references` are
        // facts from the identical inventory row, so there is no reason
        // for them to live in two separate write passes.
        sqlx::query(
            "DELETE FROM deployment_reference WHERE environment_id = $1 \
             AND element_id IN (SELECT id FROM arch_element WHERE repo_id = $2)",
        )
        .bind(environment_id)
        .bind(repo_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to clear the previous deployment references: {e}")))?;

        // Mirrors `store.rs::replace_model`'s own "success clears the
        // previous error" behavior for `arch_source.parse_error`.
        sqlx::query("UPDATE environment SET last_import_error = NULL WHERE id = $1")
            .bind(environment_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to clear the environment's own import error: {e}")))?;

        for entry in entries {
            let element_id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM arch_element WHERE repo_id = $1 AND name = $2")
                .bind(repo_id.as_uuid())
                .bind(&entry.element)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to resolve element {:?}: {e}", entry.element)))?;
            let Some(element_id) = element_id else {
                continue;
            };
            let version_source = entry.version.as_ref().map(|_| VersionSource::Inventory.as_db_str());
            sqlx::query(
                "INSERT INTO deployment_unit \
                 (id, element_id, environment_id, inventory_ref, config_digest, address, deployed_version, version_source) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(Uuid::new_v4())
            .bind(element_id)
            .bind(environment_id)
            .bind(inventory_ref)
            .bind(config_digest)
            .bind(&entry.address)
            .bind(&entry.version)
            .bind(version_source)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to insert a deployment unit for {:?}: {e}", entry.element)))?;

            for reference in &entry.references {
                sqlx::query("INSERT INTO deployment_reference (id, element_id, environment_id, address) VALUES ($1, $2, $3, $4)")
                    .bind(Uuid::new_v4())
                    .bind(element_id)
                    .bind(environment_id)
                    .bind(reference)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to insert a deployment reference for {:?}: {e}", entry.element)))?;
            }
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the deployment units: {e}")))?;
        Ok(())
    }

    /// Records that this environment's own inventory file failed to
    /// parse on the most recent import attempt, leaving whatever
    /// `deployment_unit` rows it already had completely untouched —
    /// `2-E6`, the same §8.15/`1a-I2` discipline `arch_source.
    /// parse_error` already established, applied to a different file.
    pub async fn record_environment_import_error(&self, environment_id: Uuid, error: &str) -> Result<()> {
        sqlx::query("UPDATE environment SET last_import_error = $1 WHERE id = $2")
            .bind(error)
            .bind(environment_id)
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to record an environment import error: {e}")))?;
        Ok(())
    }

    /// Removes every `deployment_unit` row this repo's own elements have
    /// on `environment_id` — the honest response to an environment's
    /// inventory file disappearing from the default branch (`2-E5`):
    /// leaving the last-known version would show a stand running a
    /// version that's no longer declared anywhere, the same "an absent
    /// file is as much a fact as a present one" reasoning
    /// `store.rs::ArchitectureStore::clear`'s own doc already used for
    /// `architecture.yaml` itself.
    pub async fn clear_deployment_units(&self, repo_id: RepoId, environment_id: Uuid) -> Result<()> {
        sqlx::query(
            "DELETE FROM deployment_unit WHERE environment_id = $1 \
             AND element_id IN (SELECT id FROM arch_element WHERE repo_id = $2)",
        )
        .bind(environment_id)
        .bind(repo_id.as_uuid())
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to clear deployment units for a removed inventory file: {e}")))?;
        Ok(())
    }

    /// Overwrites one existing deployment unit's `deployed_version` with
    /// a CD-reported one, flipping `version_source` to `Cd` (plan §8.4:
    /// "first inventory, then CD" — a CD report, whenever and however it
    /// arrives, always wins over the inventory-sourced value). No route
    /// or consumer calls this yet — nothing in this codebase ingests a
    /// CD report today, and the plan itself never designs that channel
    /// (`tasks/phase-8-context.md`'s 2026-08-25, `8c-5` entry) — this is
    /// the real, tested mechanism (`2-E3`) a future ingestion path
    /// reuses rather than reimplements, the same "mechanism now, live
    /// caller later" precedent `8a-7`'s own `any_repo_readable` set.
    /// Only updates a row that already exists (an inventory import must
    /// have declared this `(element, environment)` pair first) — a CD
    /// report about a service/stand combination nothing ever deployed is
    /// not this function's problem to invent a row for.
    pub async fn report_cd_version(&self, repo_id: RepoId, environment_id: Uuid, element_name: &str, version: &str) -> Result<()> {
        sqlx::query(
            "UPDATE deployment_unit SET deployed_version = $1, version_source = 'cd' \
             WHERE environment_id = $2 \
             AND element_id = (SELECT id FROM arch_element WHERE repo_id = $3 AND name = $4)",
        )
        .bind(version)
        .bind(environment_id)
        .bind(repo_id.as_uuid())
        .bind(element_name)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record a CD-reported version for {element_name:?}: {e}")))?;
        Ok(())
    }

    /// Every `deployment_unit` row for this repo's own elements, across
    /// every environment — a caller narrows to one environment/element
    /// itself; no route reads this yet (this row's own scope stops at
    /// the store, matching `8a-5`'s own "write now, read comes later"
    /// split), so there's no real access pattern yet to optimize this
    /// query shape around.
    pub async fn get_deployment_units(&self, repo_id: RepoId) -> Result<Vec<StoredDeploymentUnit>> {
        let rows: Vec<DeploymentUnitRow> = sqlx::query_as(
            "SELECT e.name, env.name, d.address, d.deployed_version, d.version_source, d.inventory_ref, d.config_digest \
             FROM deployment_unit d \
             JOIN arch_element e ON e.id = d.element_id \
             JOIN environment env ON env.id = d.environment_id \
             WHERE e.repo_id = $1 \
             ORDER BY e.name, env.name",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read deployment_unit: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|(element, environment, address, deployed_version, version_source, inventory_ref, config_digest)| StoredDeploymentUnit {
                element,
                environment,
                address,
                deployed_version,
                version_source: version_source.as_deref().map(VersionSource::from_db_str),
                inventory_ref,
                config_digest,
            })
            .collect())
    }

    /// Every `deployment_reference` row for this repo's own elements,
    /// across every environment — `(element_name, environment_name,
    /// address)`, already normalized. Task 8d-4c's own job to turn these
    /// into `architecture::ConfigReference` facts scoped to one
    /// environment at a time for `l2::evaluate`; this method itself
    /// stays a flat read, the same "no route reads this yet, write now,
    /// consumer comes later" split `8a-5` already established.
    pub async fn get_deployment_references(&self, repo_id: RepoId) -> Result<Vec<(String, String, String)>> {
        sqlx::query_as(
            "SELECT e.name, env.name, r.address \
             FROM deployment_reference r \
             JOIN arch_element e ON e.id = r.element_id \
             JOIN environment env ON env.id = r.environment_id \
             WHERE e.repo_id = $1 \
             ORDER BY e.name, env.name, r.address",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read deployment_reference: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Element, ElementKind, Model};

    async fn store_with_one_element() -> (ArchitectureStore, RepoId, Uuid) {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        let store = ArchitectureStore::new(pool);
        let org_id = Uuid::new_v4();
        let model = Model {
            elements: vec![Element { stable_id: None, name: "Billing".to_string(), kind: ElementKind::Container, parent: None, bindings: vec![] }],
            relations: vec![],
            environments: vec![],
        };
        store.replace_model(repo_id, Some(org_id), "sha1", &model).await.unwrap();
        (store, repo_id, org_id)
    }

    #[test]
    fn version_source_round_trips_through_its_db_string() {
        assert_eq!(VersionSource::from_db_str(VersionSource::Inventory.as_db_str()), VersionSource::Inventory);
        assert_eq!(VersionSource::from_db_str(VersionSource::Cd.as_db_str()), VersionSource::Cd);
    }

    /// `2-E1`: one element on two stands is two independently
    /// replaceable rows -- re-importing `prod` must never touch `stage`.
    #[tokio::test]
    async fn a_deployment_unit_round_trips_per_environment_independently() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let stage_id = store.ensure_environment(org_id, "stage").await.unwrap();

        let prod_entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("https://billing.internal:8443".to_string()), version: Some("1.4.2".to_string()), references: vec![] }];
        let stage_entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("https://billing-stage.internal:8443".to_string()), version: Some("1.5.0-rc1".to_string()), references: vec![] }];
        store.replace_deployment_units(repo_id, prod_id, &prod_entries, "repo:sha1:deploy/prod.yaml", "digest-prod").await.unwrap();
        store.replace_deployment_units(repo_id, stage_id, &stage_entries, "repo:sha1:deploy/stage.yaml", "digest-stage").await.unwrap();

        let mut units = store.get_deployment_units(repo_id).await.unwrap();
        units.sort_by(|a, b| a.environment.cmp(&b.environment));
        assert_eq!(units.len(), 2, "one element on two stands must be two independent rows, not one merged row: {units:?}");

        let prod = units.iter().find(|u| u.environment == "prod").unwrap();
        assert_eq!(prod.address.as_deref(), Some("https://billing.internal:8443"));
        assert_eq!(prod.deployed_version.as_deref(), Some("1.4.2"));
        assert_eq!(prod.version_source, Some(VersionSource::Inventory));
        assert_eq!(prod.inventory_ref, "repo:sha1:deploy/prod.yaml");

        let stage = units.iter().find(|u| u.environment == "stage").unwrap();
        assert_eq!(stage.address.as_deref(), Some("https://billing-stage.internal:8443"));
        assert_eq!(stage.deployed_version.as_deref(), Some("1.5.0-rc1"));

        // Re-import prod alone with a different fact -- stage must be untouched.
        let prod_entries_v2 = vec![InventoryEntry { element: "Billing".to_string(), address: Some("https://billing.internal:8443".to_string()), version: Some("1.4.3".to_string()), references: vec![] }];
        store.replace_deployment_units(repo_id, prod_id, &prod_entries_v2, "repo:sha2:deploy/prod.yaml", "digest-prod-2").await.unwrap();

        let units_after = store.get_deployment_units(repo_id).await.unwrap();
        assert_eq!(units_after.len(), 2, "re-importing one environment must not duplicate or drop the other's row");
        let prod_after = units_after.iter().find(|u| u.environment == "prod").unwrap();
        assert_eq!(prod_after.deployed_version.as_deref(), Some("1.4.3"));
        let stage_after = units_after.iter().find(|u| u.environment == "stage").unwrap();
        assert_eq!(stage_after.deployed_version.as_deref(), Some("1.5.0-rc1"), "stage must be untouched by prod's own re-import");
    }

    #[tokio::test]
    async fn an_inventory_entry_naming_an_unknown_element_is_skipped_not_an_import_error() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let entries = vec![
            InventoryEntry { element: "Billing".to_string(), address: Some("a:1".to_string()), version: None, references: vec![] },
            InventoryEntry { element: "GhostService".to_string(), address: Some("b:2".to_string()), version: None, references: vec![] },
        ];
        store.replace_deployment_units(repo_id, prod_id, &entries, "ref", "digest").await.unwrap();

        let units = store.get_deployment_units(repo_id).await.unwrap();
        assert_eq!(units.len(), 1, "the unknown-element entry must be skipped, not fail the whole import: {units:?}");
        assert_eq!(units[0].element, "Billing");
    }

    #[tokio::test]
    async fn ensure_environment_is_idempotent() {
        let (store, _repo_id, org_id) = store_with_one_element().await;
        let first = store.ensure_environment(org_id, "prod").await.unwrap();
        let second = store.ensure_environment(org_id, "prod").await.unwrap();
        assert_eq!(first, second, "the same (org_id, name) must resolve to the same environment row every time");
    }

    async fn last_import_error(store: &ArchitectureStore, environment_id: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT last_import_error FROM environment WHERE id = $1").bind(environment_id).fetch_one(&store.db_pool).await.unwrap()
    }

    /// `2-E3`: a CD-reported version overwrites the inventory-sourced one
    /// and flips `version_source` to `Cd` -- the store-level mechanism
    /// plan §8.4 names, with no live ingestion route yet (see this
    /// module's own doc on `report_cd_version`).
    #[tokio::test]
    async fn a_cd_report_overwrites_the_inventory_version_and_flips_version_source_to_cd() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("a:1".to_string()), version: Some("1.4.2".to_string()), references: vec![] }];
        store.replace_deployment_units(repo_id, prod_id, &entries, "ref", "digest").await.unwrap();

        store.report_cd_version(repo_id, prod_id, "Billing", "1.4.3-hotfix").await.unwrap();

        let units = store.get_deployment_units(repo_id).await.unwrap();
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].deployed_version.as_deref(), Some("1.4.3-hotfix"));
        assert_eq!(units[0].version_source, Some(VersionSource::Cd));
        // The address itself is inventory-only information -- a CD
        // version report must not touch it.
        assert_eq!(units[0].address.as_deref(), Some("a:1"));
    }

    /// `2-E5`: a disappeared inventory file must not leave the last
    /// known version showing -- the stand no longer declares it
    /// anywhere.
    #[tokio::test]
    async fn clearing_deployment_units_removes_the_stale_row_not_just_its_version() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("a:1".to_string()), version: Some("1.4.2".to_string()), references: vec![] }];
        store.replace_deployment_units(repo_id, prod_id, &entries, "ref", "digest").await.unwrap();
        assert_eq!(store.get_deployment_units(repo_id).await.unwrap().len(), 1);

        store.clear_deployment_units(repo_id, prod_id).await.unwrap();
        assert!(store.get_deployment_units(repo_id).await.unwrap().is_empty(), "a removed inventory file must not leave a stale row behind");
    }

    /// `2-E6`: a broken inventory file records its own error and leaves
    /// the previous `deployment_unit` rows for that environment
    /// untouched -- the same §8.15/`1a-I2` discipline for a different
    /// file.
    #[tokio::test]
    async fn recording_an_environment_import_error_leaves_previous_deployment_units_untouched() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("a:1".to_string()), version: Some("1.4.2".to_string()), references: vec![] }];
        store.replace_deployment_units(repo_id, prod_id, &entries, "ref", "digest").await.unwrap();

        store.record_environment_import_error(prod_id, "line 3: unexpected mapping").await.unwrap();

        assert_eq!(last_import_error(&store, prod_id).await, Some("line 3: unexpected mapping".to_string()));
        let units = store.get_deployment_units(repo_id).await.unwrap();
        assert_eq!(units.len(), 1, "a broken inventory file must not wipe the previous good deployment units");
        assert_eq!(units[0].deployed_version.as_deref(), Some("1.4.2"));

        // A later successful import must clear the recorded error.
        store.replace_deployment_units(repo_id, prod_id, &entries, "ref2", "digest2").await.unwrap();
        assert_eq!(last_import_error(&store, prod_id).await, None, "a successful reimport must clear the previous error, same as arch_source.parse_error");
    }

    /// `8d-4a`: `deployment_reference` rides the same import as
    /// `deployment_unit` and is independently replaceable the same way.
    #[tokio::test]
    async fn deployment_references_round_trip_and_are_replaced_with_deployment_units() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let entries = vec![InventoryEntry {
            element: "Billing".to_string(),
            address: Some("https://billing.internal:8443".to_string()),
            version: Some("1.4.2".to_string()),
            references: vec!["postgres://ledger-db:5432".to_string(), "redis://cache.internal:6379".to_string()],
        }];
        store.replace_deployment_units(repo_id, prod_id, &entries, "ref", "digest").await.unwrap();

        let mut refs = store.get_deployment_references(repo_id).await.unwrap();
        refs.sort();
        assert_eq!(
            refs,
            vec![
                ("Billing".to_string(), "prod".to_string(), "postgres://ledger-db:5432".to_string()),
                ("Billing".to_string(), "prod".to_string(), "redis://cache.internal:6379".to_string()),
            ]
        );

        // Re-importing with fewer references must not leave the old ones behind.
        let fewer = vec![InventoryEntry {
            element: "Billing".to_string(),
            address: Some("https://billing.internal:8443".to_string()),
            version: Some("1.4.2".to_string()),
            references: vec!["postgres://ledger-db:5432".to_string()],
        }];
        store.replace_deployment_units(repo_id, prod_id, &fewer, "ref2", "digest2").await.unwrap();
        let refs_after = store.get_deployment_references(repo_id).await.unwrap();
        assert_eq!(refs_after, vec![("Billing".to_string(), "prod".to_string(), "postgres://ledger-db:5432".to_string())]);
    }
}
