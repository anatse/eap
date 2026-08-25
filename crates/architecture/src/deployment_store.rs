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

use crate::{ArchitectureStore, InventoryEntry};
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

impl ArchitectureStore {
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
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the deployment units: {e}")))?;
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
            elements: vec![Element { name: "Billing".to_string(), kind: ElementKind::Container, parent: None, bindings: vec![] }],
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

        let prod_entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("https://billing.internal:8443".to_string()), version: Some("1.4.2".to_string()) }];
        let stage_entries = vec![InventoryEntry { element: "Billing".to_string(), address: Some("https://billing-stage.internal:8443".to_string()), version: Some("1.5.0-rc1".to_string()) }];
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
        let prod_entries_v2 = vec![InventoryEntry { element: "Billing".to_string(), address: Some("https://billing.internal:8443".to_string()), version: Some("1.4.3".to_string()) }];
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
            InventoryEntry { element: "Billing".to_string(), address: Some("a:1".to_string()), version: None },
            InventoryEntry { element: "GhostService".to_string(), address: Some("b:2".to_string()), version: None },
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
}
