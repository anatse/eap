//! The Postgres projection of the corrected, layered inventory model
//! (task 8e-7, `tasks/architecture-model-8e-correction.md` §5.1,
//! `db/changelogs/0053-environment-source.sql` /
//! `0054-deployment-endpoint-and-config-key.sql`) — `environment_source`/
//! `deployment_endpoint`/`config_key`, a fourth, focused `impl
//! ArchitectureStore` block alongside `store.rs`/`deployment_store.rs`/
//! `conformance_setting.rs`, matching this crate's own "one file per
//! concern" convention.
//!
//! **These methods are dumb persistence, same as every other store
//! method in this crate.** Resolving a source's wire-form `repo:` name
//! to a real [`RepoId`], deciding which [`crate::EffectiveValue`]s
//! become which `config_key` rows, and attributing a
//! [`crate::ExtractedEndpoint`] to an element are all `8e-8`'s own job
//! (the actual import pipeline rework) — this module only stores
//! already-resolved facts and reads them back.
//!
//! **`environment_source` replace is scoped by `(environment_id,
//! declaring_repo_id)`, not `(environment_id, repo_id)`** — unlike
//! `deployment_unit`/`deployment_reference`, a source row has no element
//! to chain ownership through, and its own `repo_id` names the source's
//! *target* repo (which could be a third, unrelated repo entirely), not
//! which `architecture.yaml` declared it. See the migration's own doc
//! for the full reasoning.
//!
//! **`config_key` has no explicit replace method at all** — `source_id`
//! is `ON DELETE CASCADE` (`0054`), so replacing `environment_source`
//! already removes every `config_key` row that pointed at a
//! now-superseded source. [`ArchitectureStore::insert_config_keys`] is a
//! plain bulk insert, meant to run immediately after
//! [`ArchitectureStore::replace_environment_sources`] in the same
//! import — inserting into a table that's already been cleared by the
//! cascade, not one this method clears itself.

use crate::ArchitectureStore;
use common::{Error, RepoId, Result};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEnvironmentSource {
    /// The source's own resolved target repo — `None` only ever means
    /// "same as the declaring repo" *before* `8e-8`'s own resolution
    /// step runs; a caller of this store method is expected to have
    /// already resolved it (or deliberately left it `None` for that
    /// exact meaning).
    pub repo_id: Option<RepoId>,
    pub git_ref: Option<String>,
    pub path: String,
    pub overlay: Option<String>,
    pub dialect: String,
    pub layer_index: i32,
    pub source_ref: String,
    pub content_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEnvironmentSource {
    pub id: Uuid,
    pub repo_id: Option<RepoId>,
    pub git_ref: Option<String>,
    pub path: String,
    pub overlay: Option<String>,
    pub dialect: String,
    pub layer_index: i32,
    pub source_ref: String,
    pub content_digest: String,
    pub last_import_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDeploymentEndpoint {
    pub element: String,
    pub name: String,
    pub address: String,
    pub source_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDeploymentEndpoint {
    pub element: String,
    pub environment: String,
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewConfigKey {
    pub source_id: Uuid,
    pub element: Option<String>,
    pub key: String,
    pub value_digest: String,
    pub layer_index: i32,
}

type EnvironmentSourceRow = (Uuid, Option<Uuid>, Option<String>, String, Option<String>, String, i32, String, String, Option<String>);
type NamedEnvironmentSourceRow = (String, Uuid, Option<Uuid>, Option<String>, String, Option<String>, String, i32, String, String, Option<String>);

impl ArchitectureStore {
    /// Replaces every `environment_source` row this `declaring_repo_id`
    /// declared for `environment_id` — delete-then-insert, scoped so a
    /// different repo's own independently-declared sources for a
    /// same-named environment are untouched (see this module's own doc).
    /// Returns the freshly-inserted rows' own ids, in the same order as
    /// `sources`, so a caller can attach `deployment_endpoint`/
    /// `config_key` rows to the right source within the same import.
    pub async fn replace_environment_sources(&self, environment_id: Uuid, declaring_repo_id: RepoId, sources: &[NewEnvironmentSource]) -> Result<Vec<Uuid>> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        sqlx::query("DELETE FROM environment_source WHERE environment_id = $1 AND declaring_repo_id = $2")
            .bind(environment_id)
            .bind(declaring_repo_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to clear the previous environment sources: {e}")))?;

        let mut ids = Vec::with_capacity(sources.len());
        for source in sources {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO environment_source \
                 (id, environment_id, declaring_repo_id, repo_id, git_ref, path, overlay, dialect, layer_index, source_ref, content_digest) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            )
            .bind(id)
            .bind(environment_id)
            .bind(declaring_repo_id.as_uuid())
            .bind(source.repo_id.map(|r| r.as_uuid()))
            .bind(&source.git_ref)
            .bind(&source.path)
            .bind(&source.overlay)
            .bind(&source.dialect)
            .bind(source.layer_index)
            .bind(&source.source_ref)
            .bind(&source.content_digest)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to insert an environment source for {:?}: {e}", source.path)))?;
            ids.push(id);
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the environment sources: {e}")))?;
        Ok(ids)
    }

    /// Records that one specific source (not the whole environment)
    /// failed to decode on the most recent import — per-source error
    /// isolation (`8e-8`'s own DoD): one bad file in a 40-file stand
    /// must not blank out every other source's own successfully-decoded
    /// data.
    pub async fn record_environment_source_import_error(&self, source_id: Uuid, error: &str) -> Result<()> {
        sqlx::query("UPDATE environment_source SET last_import_error = $1 WHERE id = $2")
            .bind(error)
            .bind(source_id)
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to record an environment source import error: {e}")))?;
        Ok(())
    }

    /// Every `environment_source` row for `environment_id`, in layer
    /// order (lowest precedence first) — no route reads this yet
    /// (`8a-5`'s own "write now, read comes later" split).
    pub async fn get_environment_sources(&self, environment_id: Uuid) -> Result<Vec<StoredEnvironmentSource>> {
        let rows: Vec<EnvironmentSourceRow> = sqlx::query_as(
            "SELECT id, repo_id, git_ref, path, overlay, dialect, layer_index, source_ref, content_digest, last_import_error \
             FROM environment_source WHERE environment_id = $1 ORDER BY layer_index",
        )
        .bind(environment_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read environment_source: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|(id, repo_id, git_ref, path, overlay, dialect, layer_index, source_ref, content_digest, last_import_error)| StoredEnvironmentSource {
                id,
                repo_id: repo_id.map(RepoId::new),
                git_ref,
                path,
                overlay,
                dialect,
                layer_index,
                source_ref,
                content_digest,
                last_import_error,
            })
            .collect())
    }

    /// Every `environment_source` row *declared by* `repo_id` (i.e.
    /// `declaring_repo_id = repo_id`), across every environment —
    /// `(environment name, its own source row)`, ordered by environment
    /// name then layer index. Mirrors `get_config_key_summary`'s own
    /// existing JOIN shape (`environment_source` → `environment`) rather
    /// than requiring an environment-name-to-id lookup, which doesn't
    /// exist anywhere in this crate. The real read the architecture UI
    /// needs to stop showing a stand as a bare name with no visible
    /// content (real user feedback: "стенды даже не ссылки на
    /// инвентори").
    pub async fn get_environment_sources_for_repo(&self, repo_id: RepoId) -> Result<Vec<(String, StoredEnvironmentSource)>> {
        let rows: Vec<NamedEnvironmentSourceRow> = sqlx::query_as(
            "SELECT env.name, es.id, es.repo_id, es.git_ref, es.path, es.overlay, es.dialect, es.layer_index, es.source_ref, es.content_digest, es.last_import_error \
             FROM environment_source es \
             JOIN environment env ON env.id = es.environment_id \
             WHERE es.declaring_repo_id = $1 \
             ORDER BY env.name, es.layer_index",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read environment_source for repo {repo_id}: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|(env_name, id, source_repo_id, git_ref, path, overlay, dialect, layer_index, source_ref, content_digest, last_import_error)| {
                (
                    env_name,
                    StoredEnvironmentSource { id, repo_id: source_repo_id.map(RepoId::new), git_ref, path, overlay, dialect, layer_index, source_ref, content_digest, last_import_error },
                )
            })
            .collect())
    }

    /// Replaces every `deployment_endpoint` row this repo's own elements
    /// have on `environment_id` — same delete-then-insert-scoped-by-
    /// element-ownership shape `replace_deployment_units` already uses.
    /// An endpoint naming an element this repo's projection doesn't have
    /// is skipped, not an import error — the same tolerant posture
    /// `replace_deployment_units` already established for the identical
    /// situation.
    pub async fn replace_deployment_endpoints(&self, repo_id: RepoId, environment_id: Uuid, endpoints: &[NewDeploymentEndpoint]) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        sqlx::query(
            "DELETE FROM deployment_endpoint WHERE environment_id = $1 \
             AND element_id IN (SELECT id FROM arch_element WHERE repo_id = $2)",
        )
        .bind(environment_id)
        .bind(repo_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to clear the previous deployment endpoints: {e}")))?;

        for endpoint in endpoints {
            let element_id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM arch_element WHERE repo_id = $1 AND name = $2")
                .bind(repo_id.as_uuid())
                .bind(&endpoint.element)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to resolve element {:?}: {e}", endpoint.element)))?;
            let Some(element_id) = element_id else {
                continue;
            };
            sqlx::query("INSERT INTO deployment_endpoint (id, element_id, environment_id, name, address, source_id) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(Uuid::new_v4())
                .bind(element_id)
                .bind(environment_id)
                .bind(&endpoint.name)
                .bind(&endpoint.address)
                .bind(endpoint.source_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert a deployment endpoint for {:?}: {e}", endpoint.element)))?;
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the deployment endpoints: {e}")))?;
        Ok(())
    }

    /// Every `deployment_endpoint` row for this repo's own elements,
    /// across every environment.
    pub async fn get_deployment_endpoints(&self, repo_id: RepoId) -> Result<Vec<StoredDeploymentEndpoint>> {
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT e.name, env.name, d.name, d.address \
             FROM deployment_endpoint d \
             JOIN arch_element e ON e.id = d.element_id \
             JOIN environment env ON env.id = d.environment_id \
             WHERE e.repo_id = $1 \
             ORDER BY e.name, env.name, d.name",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read deployment_endpoint: {e}")))?;

        Ok(rows.into_iter().map(|(element, environment, name, address)| StoredDeploymentEndpoint { element, environment, name, address }).collect())
    }

    /// Bulk-inserts `config_key` rows — see this module's own doc for
    /// why there's no separate delete step: `source_id`'s `ON DELETE
    /// CASCADE` means [`ArchitectureStore::replace_environment_sources`]
    /// already cleared out every row for a superseded source before this
    /// ever runs. A key naming an element this repo's projection doesn't
    /// have is stored with `element_id = NULL` (an unattributed key is
    /// still a real key for identity purposes, §5.1's own "`element_id`
    /// NULL" — unlike an endpoint or reference, which name nothing
    /// useful without an element).
    pub async fn insert_config_keys(&self, repo_id: RepoId, environment_id: Uuid, keys: &[NewConfigKey]) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        for key in keys {
            let element_id: Option<Uuid> = match &key.element {
                Some(name) => sqlx::query_scalar("SELECT id FROM arch_element WHERE repo_id = $1 AND name = $2")
                    .bind(repo_id.as_uuid())
                    .bind(name)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to resolve element {name:?}: {e}")))?,
                None => None,
            };
            sqlx::query("INSERT INTO config_key (id, environment_id, source_id, element_id, key, value_digest, layer_index) VALUES ($1, $2, $3, $4, $5, $6, $7)")
                .bind(Uuid::new_v4())
                .bind(environment_id)
                .bind(key.source_id)
                .bind(element_id)
                .bind(&key.key)
                .bind(&key.value_digest)
                .bind(key.layer_index)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert a config key {:?}: {e}", key.key)))?;
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the config keys: {e}")))?;
        Ok(())
    }

    /// Every `config_key` row for `environment_id` — `(key,
    /// value_digest, layer_index, source_id)`, no route reads this yet.
    pub async fn get_config_keys(&self, environment_id: Uuid) -> Result<Vec<(String, String, i32, Uuid)>> {
        sqlx::query_as("SELECT key, value_digest, layer_index, source_id FROM config_key WHERE environment_id = $1 ORDER BY layer_index, key")
            .bind(environment_id)
            .fetch_all(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read config_key: {e}")))
    }

    /// Every `config_key` row for this repo's own declared environments,
    /// across every environment — `(environment name, the declaring
    /// source's own path, layer_index, key, the source's own resolved
    /// target repo)`. `8f-2`'s own read for `identity::compare_layers`:
    /// one `environment_source` row's own `path` stands in for "which
    /// layer," matching `l2.rs`'s own established pattern of reading a
    /// *stored* deployment fact fresh from Postgres at check time rather
    /// than re-deriving it from git (identity findings are
    /// source-granularity, not the finer per-file granularity
    /// `identity.rs`'s own `LayerKeys` can in principle express —
    /// `config_key` has no per-file column by design, see `0054`'s own
    /// migration comment). The trailing `repo_id` is `8f-3`'s own read —
    /// which real repo a source's own path lives in, for visibility
    /// redaction against a finding that names it.
    pub async fn get_config_key_summary(&self, repo_id: RepoId) -> Result<Vec<(String, String, i32, String, Option<Uuid>)>> {
        sqlx::query_as(
            "SELECT env.name, es.path, ck.layer_index, ck.key, es.repo_id \
             FROM config_key ck \
             JOIN environment_source es ON es.id = ck.source_id \
             JOIN environment env ON env.id = ck.environment_id \
             WHERE es.declaring_repo_id = $1 \
             ORDER BY env.name, ck.layer_index, ck.key",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the config_key summary: {e}")))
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

    fn source(path: &str, layer_index: i32) -> NewEnvironmentSource {
        NewEnvironmentSource {
            repo_id: None,
            git_ref: None,
            path: path.to_string(),
            overlay: None,
            dialect: "yaml".to_string(),
            layer_index,
            source_ref: format!("repo:sha1:{path}"),
            content_digest: "digest".to_string(),
        }
    }

    #[tokio::test]
    async fn environment_sources_round_trip_in_layer_order() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();

        let ids = store.replace_environment_sources(env_id, repo_id, &[source("defaults.yaml", 0), source("overrides.yaml", 1)]).await.unwrap();
        assert_eq!(ids.len(), 2);

        let stored = store.get_environment_sources(env_id).await.unwrap();
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[0].path, "defaults.yaml");
        assert_eq!(stored[0].layer_index, 0);
        assert_eq!(stored[1].path, "overrides.yaml");
        assert_eq!(stored[1].layer_index, 1);
    }

    #[tokio::test]
    async fn a_different_repos_own_declared_sources_for_the_same_environment_are_untouched_by_this_repos_reimport() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let other_repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(other_repo_id.as_uuid())
            .bind(format!("repo-{other_repo_id}"))
            .bind(format!("/tmp/{other_repo_id}"))
            .execute(&store.db_pool)
            .await
            .unwrap();

        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        store.replace_environment_sources(env_id, repo_id, &[source("mine.yaml", 0)]).await.unwrap();
        store.replace_environment_sources(env_id, other_repo_id, &[source("theirs.yaml", 0)]).await.unwrap();

        // Re-import this repo's own sources alone.
        store.replace_environment_sources(env_id, repo_id, &[source("mine-v2.yaml", 0)]).await.unwrap();

        let mut stored = store.get_environment_sources(env_id).await.unwrap();
        stored.sort_by(|a, b| a.path.cmp(&b.path));
        let paths: Vec<&str> = stored.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["mine-v2.yaml", "theirs.yaml"], "the other repo's own declared source must survive this repo's own re-import: {stored:?}");
    }

    #[tokio::test]
    async fn a_source_import_error_is_recorded_per_source_not_per_environment() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let ids = store.replace_environment_sources(env_id, repo_id, &[source("a.yaml", 0), source("b.yaml", 1)]).await.unwrap();

        store.record_environment_source_import_error(ids[0], "a.yaml: not valid UTF-8").await.unwrap();

        let stored = store.get_environment_sources(env_id).await.unwrap();
        let a = stored.iter().find(|s| s.path == "a.yaml").unwrap();
        let b = stored.iter().find(|s| s.path == "b.yaml").unwrap();
        assert_eq!(a.last_import_error.as_deref(), Some("a.yaml: not valid UTF-8"));
        assert!(b.last_import_error.is_none(), "one source's own decode failure must not touch a sibling source's row");
    }

    #[tokio::test]
    async fn deployment_endpoints_round_trip_multiple_names_per_element() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let source_ids = store.replace_environment_sources(env_id, repo_id, &[source("a.conf", 0)]).await.unwrap();

        store
            .replace_deployment_endpoints(
                repo_id,
                env_id,
                &[
                    NewDeploymentEndpoint { element: "Billing".to_string(), name: "http".to_string(), address: "billing.internal:8080".to_string(), source_id: Some(source_ids[0]) },
                    NewDeploymentEndpoint { element: "Billing".to_string(), name: "mtls".to_string(), address: "billing.internal:8443".to_string(), source_id: Some(source_ids[0]) },
                ],
            )
            .await
            .unwrap();

        let mut endpoints = store.get_deployment_endpoints(repo_id).await.unwrap();
        endpoints.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(
            endpoints,
            vec![
                StoredDeploymentEndpoint { element: "Billing".to_string(), environment: "prod".to_string(), name: "http".to_string(), address: "billing.internal:8080".to_string() },
                StoredDeploymentEndpoint { element: "Billing".to_string(), environment: "prod".to_string(), name: "mtls".to_string(), address: "billing.internal:8443".to_string() },
            ],
            "one element must be able to declare more than one simultaneous endpoint (correction doc S2 defect 4)"
        );
    }

    #[tokio::test]
    async fn an_endpoint_naming_an_unknown_element_is_skipped_not_an_error() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        store
            .replace_deployment_endpoints(repo_id, env_id, &[NewDeploymentEndpoint { element: "Nonexistent".to_string(), name: "http".to_string(), address: "x".to_string(), source_id: None }])
            .await
            .unwrap();
        assert!(store.get_deployment_endpoints(repo_id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn config_keys_are_cleared_automatically_when_their_own_source_is_replaced() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let source_ids = store.replace_environment_sources(env_id, repo_id, &[source("a.yaml", 0)]).await.unwrap();

        store
            .insert_config_keys(
                repo_id,
                env_id,
                &[
                    NewConfigKey { source_id: source_ids[0], element: Some("Billing".to_string()), key: "billing.endpoint.http".to_string(), value_digest: "d1".to_string(), layer_index: 0 },
                    NewConfigKey { source_id: source_ids[0], element: None, key: "unattributed.key".to_string(), value_digest: "d2".to_string(), layer_index: 0 },
                ],
            )
            .await
            .unwrap();

        let keys = store.get_config_keys(env_id).await.unwrap();
        assert_eq!(keys.len(), 2);

        // Re-declaring this repo's own sources for the environment
        // deletes the old `environment_source` row -- `ON DELETE
        // CASCADE` must take the old config_key rows with it.
        store.replace_environment_sources(env_id, repo_id, &[source("a.yaml", 0)]).await.unwrap();
        assert!(store.get_config_keys(env_id).await.unwrap().is_empty(), "config_key rows must not outlive the environment_source they came from");
    }

    #[tokio::test]
    async fn config_key_summary_names_the_declaring_sources_own_path_per_layer() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let source_ids = store.replace_environment_sources(env_id, repo_id, &[source("deploy/defaults", 0), source("deploy/prod", 1)]).await.unwrap();
        store
            .insert_config_keys(
                repo_id,
                env_id,
                &[
                    NewConfigKey { source_id: source_ids[0], element: None, key: "a".to_string(), value_digest: "d".to_string(), layer_index: 0 },
                    NewConfigKey { source_id: source_ids[1], element: None, key: "a".to_string(), value_digest: "d2".to_string(), layer_index: 1 },
                    NewConfigKey { source_id: source_ids[1], element: None, key: "b".to_string(), value_digest: "d3".to_string(), layer_index: 1 },
                ],
            )
            .await
            .unwrap();

        let summary = store.get_config_key_summary(repo_id).await.unwrap();
        assert_eq!(
            summary,
            vec![
                ("prod".to_string(), "deploy/defaults".to_string(), 0, "a".to_string(), None),
                ("prod".to_string(), "deploy/prod".to_string(), 1, "a".to_string(), None),
                ("prod".to_string(), "deploy/prod".to_string(), 1, "b".to_string(), None),
            ]
        );
    }

    #[tokio::test]
    async fn config_key_summary_names_the_sources_own_resolved_target_repo() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let mut with_repo = source("deploy/defaults", 0);
        with_repo.repo_id = Some(repo_id);
        let source_ids = store.replace_environment_sources(env_id, repo_id, &[with_repo]).await.unwrap();
        store.insert_config_keys(repo_id, env_id, &[NewConfigKey { source_id: source_ids[0], element: None, key: "a".to_string(), value_digest: "d".to_string(), layer_index: 0 }]).await.unwrap();

        let summary = store.get_config_key_summary(repo_id).await.unwrap();
        assert_eq!(summary, vec![("prod".to_string(), "deploy/defaults".to_string(), 0, "a".to_string(), Some(repo_id.as_uuid()))]);
    }

    #[tokio::test]
    async fn environment_sources_for_repo_names_which_environment_each_source_belongs_to() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let prod_id = store.ensure_environment(org_id, "prod").await.unwrap();
        let stage_id = store.ensure_environment(org_id, "stage").await.unwrap();
        store.replace_environment_sources(prod_id, repo_id, &[source("deploy/defaults", 0), source("deploy/prod", 1)]).await.unwrap();
        store.replace_environment_sources(stage_id, repo_id, &[source("deploy/stage", 0)]).await.unwrap();

        let mut all = store.get_environment_sources_for_repo(repo_id).await.unwrap();
        all.sort_by(|a, b| (a.0.as_str(), a.1.layer_index).cmp(&(b.0.as_str(), b.1.layer_index)));
        let shape: Vec<(&str, &str, i32)> = all.iter().map(|(env, s)| (env.as_str(), s.path.as_str(), s.layer_index)).collect();
        assert_eq!(shape, vec![("prod", "deploy/defaults", 0), ("prod", "deploy/prod", 1), ("stage", "deploy/stage", 0)], "{all:?}");
    }

    /// A different repo's own independently-declared sources for a
    /// same-named environment must never leak into this repo's own read
    /// — the identical scoping property `a_different_repos_own_declared_
    /// sources_for_the_same_environment_are_untouched_by_this_repos_reimport`
    /// already proves for the write side, proven here for the read.
    #[tokio::test]
    async fn environment_sources_for_repo_is_scoped_to_the_declaring_repo_only() {
        let (store, repo_id, org_id) = store_with_one_element().await;
        let other_repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(other_repo_id.as_uuid())
            .bind(format!("repo-{other_repo_id}"))
            .bind(format!("/tmp/{other_repo_id}"))
            .execute(&store.db_pool)
            .await
            .unwrap();

        let env_id = store.ensure_environment(org_id, "prod").await.unwrap();
        store.replace_environment_sources(env_id, repo_id, &[source("mine.yaml", 0)]).await.unwrap();
        store.replace_environment_sources(env_id, other_repo_id, &[source("theirs.yaml", 0)]).await.unwrap();

        let mine = store.get_environment_sources_for_repo(repo_id).await.unwrap();
        assert_eq!(mine.len(), 1, "{mine:?}");
        assert_eq!(mine[0].1.path, "mine.yaml");
    }
}
