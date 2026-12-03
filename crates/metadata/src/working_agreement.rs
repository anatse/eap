//! `WORKING_AGREEMENT_DECLARATION` (`add-working-agreement-tool` 1.10/1.11,
//! `db/changelogs/0098`). The platform-side channel for a repository's
//! working agreement — the other channel is `openspec/config.yaml` in the
//! repository itself, read by `crates/spec::parse_config` and always
//! winning over anything here (REQ-AGENT-SDD-034).
//!
//! One row is one "slot": `artifact_type = None` is the general `context`,
//! `Some(t)` is the rule for artifact type `t`. `scope` is one of
//! REQ-AGENT-SDD-033's three levels. Resolution is nearest-ancestor-wins,
//! the same `o.path @> ro.path ORDER BY nlevel(o.path) DESC` idiom
//! `branch_protection.rs` and `org_role_binding` inheritance use — this
//! crate owns the rows and that walk; merging the file channel on top and
//! turning the layers into the answer surface is `crates/spec`'s
//! `resolve_agreement_layered`, called by `apps/server`/`crates/agentgw`.

use async_trait::async_trait;

use common::{Error, OrgId, RepoId, Result};
use sqlx::PgPool;
use std::collections::BTreeMap;

/// One resolved platform-side layer for a repository, as
/// `resolve_layers_for` returns them: most-specific-first (repository, then
/// each organization ancestor nearest-first, then deployment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformAgreementLayer {
    /// `"repository"`, `"organization"`, or `"deployment"` — the string
    /// `spec::AgreementLevel::as_str` also uses, so the caller maps it
    /// straight across without a second enum.
    pub level: &'static str,
    /// The declaring organization's own `ltree` path — `Some` only for the
    /// `"organization"` level.
    pub org_path: Option<String>,
    pub context: Option<String>,
    pub rules: BTreeMap<String, String>,
}

#[async_trait]
pub trait WorkingAgreementDeclarationRepository: Send + Sync {
    /// Upsert one slot at the repository level. `artifact_type = None` sets
    /// the `context`; `Some(t)` sets the rule for `t`.
    async fn set_repo_slot(&self, repo_id: RepoId, artifact_type: Option<&str>, text: &str) -> Result<()>;
    async fn set_org_slot(&self, org_id: OrgId, artifact_type: Option<&str>, text: &str) -> Result<()>;
    async fn set_deployment_slot(&self, artifact_type: Option<&str>, text: &str) -> Result<()>;

    /// Remove one slot. A no-op (not an error) if that slot was never set.
    async fn clear_repo_slot(&self, repo_id: RepoId, artifact_type: Option<&str>) -> Result<()>;
    async fn clear_org_slot(&self, org_id: OrgId, artifact_type: Option<&str>) -> Result<()>;
    async fn clear_deployment_slot(&self, artifact_type: Option<&str>) -> Result<()>;

    /// Replace the entire repository-level declaration in one transaction:
    /// after this, this repository's own platform-side slots are exactly
    /// `context` (the general context, `None` = no context) plus one entry
    /// per key of `rules`. Any slot not named is removed.
    async fn replace_repo_declaration(&self, repo_id: RepoId, context: Option<&str>, rules: &BTreeMap<String, String>) -> Result<()>;
    async fn replace_org_declaration(&self, org_id: OrgId, context: Option<&str>, rules: &BTreeMap<String, String>) -> Result<()>;

    /// Every platform-side slot declared directly at the repository level
    /// (not inherited) — for a settings UI that edits this repository's own
    /// declaration.
    async fn repo_declaration(&self, repo_id: RepoId) -> Result<PlatformAgreementLayer>;
    async fn org_declaration(&self, org_id: OrgId) -> Result<PlatformAgreementLayer>;
    async fn deployment_declaration(&self) -> Result<PlatformAgreementLayer>;

    /// The platform-side layers that apply to `repo_id`, most-specific
    /// first: its own repository-level slots, then each organization
    /// ancestor nearest-first, then deployment. An empty vec is a valid
    /// answer (nothing declared anywhere) — never an error, matching
    /// `branch_protection`'s own "org-less repo, empty list" contract.
    async fn resolve_layers_for(&self, repo_id: RepoId) -> Result<Vec<PlatformAgreementLayer>>;
}

pub struct PostgresWorkingAgreementDeclarationRepository {
    pool: PgPool,
}

impl PostgresWorkingAgreementDeclarationRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn rows_to_layer(level: &'static str, org_path: Option<String>, rows: Vec<(Option<String>, String)>) -> PlatformAgreementLayer {
    let mut context = None;
    let mut rules = BTreeMap::new();
    for (artifact_type, text) in rows {
        match artifact_type {
            None => context = Some(text),
            Some(t) => {
                rules.insert(t, text);
            }
        }
    }
    PlatformAgreementLayer { level, org_path, context, rules }
}

#[async_trait]
impl WorkingAgreementDeclarationRepository for PostgresWorkingAgreementDeclarationRepository {
    async fn set_repo_slot(&self, repo_id: RepoId, artifact_type: Option<&str>, text: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO working_agreement_declaration (scope, repo_id, artifact_type, text) VALUES ('repository', $1, $2, $3) \
             ON CONFLICT (repo_id, artifact_type) WHERE scope = 'repository' DO UPDATE SET text = EXCLUDED.text, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(artifact_type)
        .bind(text)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn set_org_slot(&self, org_id: OrgId, artifact_type: Option<&str>, text: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO working_agreement_declaration (scope, org_id, artifact_type, text) VALUES ('organization', $1, $2, $3) \
             ON CONFLICT (org_id, artifact_type) WHERE scope = 'organization' DO UPDATE SET text = EXCLUDED.text, updated_at = now()",
        )
        .bind(org_id.as_uuid())
        .bind(artifact_type)
        .bind(text)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn set_deployment_slot(&self, artifact_type: Option<&str>, text: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO working_agreement_declaration (scope, artifact_type, text) VALUES ('deployment', $1, $2) \
             ON CONFLICT (artifact_type) WHERE scope = 'deployment' DO UPDATE SET text = EXCLUDED.text, updated_at = now()",
        )
        .bind(artifact_type)
        .bind(text)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_repo_slot(&self, repo_id: RepoId, artifact_type: Option<&str>) -> Result<()> {
        sqlx::query("DELETE FROM working_agreement_declaration WHERE scope = 'repository' AND repo_id = $1 AND artifact_type IS NOT DISTINCT FROM $2")
            .bind(repo_id.as_uuid())
            .bind(artifact_type)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_org_slot(&self, org_id: OrgId, artifact_type: Option<&str>) -> Result<()> {
        sqlx::query("DELETE FROM working_agreement_declaration WHERE scope = 'organization' AND org_id = $1 AND artifact_type IS NOT DISTINCT FROM $2")
            .bind(org_id.as_uuid())
            .bind(artifact_type)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_deployment_slot(&self, artifact_type: Option<&str>) -> Result<()> {
        sqlx::query("DELETE FROM working_agreement_declaration WHERE scope = 'deployment' AND artifact_type IS NOT DISTINCT FROM $1")
            .bind(artifact_type)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn replace_repo_declaration(&self, repo_id: RepoId, context: Option<&str>, rules: &BTreeMap<String, String>) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("DELETE FROM working_agreement_declaration WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if let Some(context) = context {
            sqlx::query("INSERT INTO working_agreement_declaration (scope, repo_id, artifact_type, text) VALUES ('repository', $1, NULL, $2)")
                .bind(repo_id.as_uuid())
                .bind(context)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        for (artifact_type, text) in rules {
            sqlx::query("INSERT INTO working_agreement_declaration (scope, repo_id, artifact_type, text) VALUES ('repository', $1, $2, $3)")
                .bind(repo_id.as_uuid())
                .bind(artifact_type)
                .bind(text)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn replace_org_declaration(&self, org_id: OrgId, context: Option<&str>, rules: &BTreeMap<String, String>) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("DELETE FROM working_agreement_declaration WHERE scope = 'organization' AND org_id = $1")
            .bind(org_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if let Some(context) = context {
            sqlx::query("INSERT INTO working_agreement_declaration (scope, org_id, artifact_type, text) VALUES ('organization', $1, NULL, $2)")
                .bind(org_id.as_uuid())
                .bind(context)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        for (artifact_type, text) in rules {
            sqlx::query("INSERT INTO working_agreement_declaration (scope, org_id, artifact_type, text) VALUES ('organization', $1, $2, $3)")
                .bind(org_id.as_uuid())
                .bind(artifact_type)
                .bind(text)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn repo_declaration(&self, repo_id: RepoId) -> Result<PlatformAgreementLayer> {
        let rows: Vec<(Option<String>, String)> = sqlx::query_as("SELECT artifact_type, text FROM working_agreement_declaration WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows_to_layer("repository", None, rows))
    }

    async fn org_declaration(&self, org_id: OrgId) -> Result<PlatformAgreementLayer> {
        let rows: Vec<(Option<String>, String)> = sqlx::query_as("SELECT artifact_type, text FROM working_agreement_declaration WHERE scope = 'organization' AND org_id = $1")
            .bind(org_id.as_uuid())
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows_to_layer("organization", None, rows))
    }

    async fn deployment_declaration(&self) -> Result<PlatformAgreementLayer> {
        let rows: Vec<(Option<String>, String)> = sqlx::query_as("SELECT artifact_type, text FROM working_agreement_declaration WHERE scope = 'deployment'")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows_to_layer("deployment", None, rows))
    }

    async fn resolve_layers_for(&self, repo_id: RepoId) -> Result<Vec<PlatformAgreementLayer>> {
        let mut layers = Vec::new();

        let repo = self.repo_declaration(repo_id).await?;
        if repo.context.is_some() || !repo.rules.is_empty() {
            layers.push(repo);
        }

        // Organization ancestors, nearest-first. An org-less repo yields
        // zero rows here, not an error.
        let org_rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
            "SELECT o.path::text, d.artifact_type, d.text \
             FROM repository r \
             JOIN organization ro ON ro.id = r.org_id \
             JOIN organization o ON o.path @> ro.path \
             JOIN working_agreement_declaration d ON d.scope = 'organization' AND d.org_id = o.id \
             WHERE r.id = $1 \
             ORDER BY nlevel(o.path) DESC, o.path::text",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        let mut current_path: Option<String> = None;
        let mut current_rows: Vec<(Option<String>, String)> = Vec::new();
        for (path, artifact_type, text) in org_rows {
            if current_path.as_deref() != Some(path.as_str()) {
                if let Some(p) = current_path.take() {
                    layers.push(rows_to_layer("organization", Some(p), std::mem::take(&mut current_rows)));
                }
                current_path = Some(path);
            }
            current_rows.push((artifact_type, text));
        }
        if let Some(p) = current_path {
            layers.push(rows_to_layer("organization", Some(p), current_rows));
        }

        let deployment = self.deployment_declaration().await?;
        if deployment.context.is_some() || !deployment.rules.is_empty() {
            layers.push(deployment);
        }

        Ok(layers)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use common::OrgSlug;

    async fn org(pool: &PgPool, slug: &str, parent: Option<OrgId>) -> (OrgId, String) {
        use crate::OrganizationRepository;
        let repo = crate::PostgresOrganizationRepository::new(pool.clone());
        let id = OrgId::generate();
        let unique = format!("{slug}_{}", id.as_uuid().simple());
        repo.create_organization(id, parent, &unique, OrgSlug::new(unique.clone()).unwrap()).await.unwrap();
        (id, unique)
    }

    async fn repo_in(pool: &PgPool, org_id: OrgId) -> RepoId {
        use crate::MetadataRepository;
        let meta = crate::PostgresMetadataRepository::new(pool.clone());
        let id = RepoId::generate();
        meta.create_repository(id, common::RepoPath::new(format!("r-{}", id.as_uuid().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        id
    }

    #[tokio::test]
    async fn a_repo_slot_upserts_in_place() {
        let pool = test_support::ephemeral_db_pool().await;
        let (o, _) = org(&pool, "acme", None).await;
        let r = repo_in(&pool, o).await;
        let store = PostgresWorkingAgreementDeclarationRepository::new(pool);

        store.set_repo_slot(r, Some("proposal"), "first").await.unwrap();
        store.set_repo_slot(r, Some("proposal"), "second").await.unwrap();
        store.set_repo_slot(r, None, "the context").await.unwrap();

        let decl = store.repo_declaration(r).await.unwrap();
        assert_eq!(decl.context.as_deref(), Some("the context"));
        assert_eq!(decl.rules.get("proposal").map(String::as_str), Some("second"));
        assert_eq!(decl.rules.len(), 1);
    }

    #[tokio::test]
    async fn resolution_is_nearest_ancestor_first_then_deployment() {
        let pool = test_support::ephemeral_db_pool().await;
        let (root, root_slug) = org(&pool, "acme", None).await;
        let (child, child_slug) = org(&pool, "platform", Some(root)).await;
        let r = repo_in(&pool, child).await;
        let store = PostgresWorkingAgreementDeclarationRepository::new(pool);

        store.set_deployment_slot(None, "deployment context").await.unwrap();
        store.set_org_slot(root, None, "root context").await.unwrap();
        store.set_org_slot(child, Some("tasks"), "child tasks rule").await.unwrap();
        store.set_repo_slot(r, Some("proposal"), "repo proposal rule").await.unwrap();

        let layers = store.resolve_layers_for(r).await.unwrap();
        // repo, child org, root org, deployment -- in that order.
        assert_eq!(layers.iter().map(|l| (l.level, l.org_path.clone())).collect::<Vec<_>>(),
            vec![("repository", None), ("organization", Some(format!("{root_slug}.{child_slug}"))), ("organization", Some(root_slug.clone())), ("deployment", None)]);
        assert_eq!(layers[0].rules.get("proposal").map(String::as_str), Some("repo proposal rule"));
        assert_eq!(layers[1].rules.get("tasks").map(String::as_str), Some("child tasks rule"));
        assert_eq!(layers[2].context.as_deref(), Some("root context"));
        assert_eq!(layers[3].context.as_deref(), Some("deployment context"));

        // Deployment rows are global in the shared ephemeral DB -- clean up.
        store.clear_deployment_slot(None).await.unwrap();
    }

    #[tokio::test]
    async fn an_org_less_repo_resolves_to_just_its_own_and_deployment() {
        let pool = test_support::ephemeral_db_pool().await;
        use crate::MetadataRepository;
        let meta = crate::PostgresMetadataRepository::new(pool.clone());
        let r = RepoId::generate();
        meta.create_repository(r, common::RepoPath::new(format!("orgless-{}", r.as_uuid().simple())).unwrap(), None, "/tmp/unused").await.unwrap();
        let store = PostgresWorkingAgreementDeclarationRepository::new(pool);

        store.set_deployment_slot(Some("specs"), "deployment specs rule").await.unwrap();
        let empty = store.resolve_layers_for(r).await.unwrap();
        assert_eq!(empty.iter().map(|l| l.level).collect::<Vec<_>>(), vec!["deployment"]);

        store.set_repo_slot(r, None, "orgless context").await.unwrap();
        let with_repo = store.resolve_layers_for(r).await.unwrap();
        assert_eq!(with_repo.iter().map(|l| l.level).collect::<Vec<_>>(), vec!["repository", "deployment"]);

        store.clear_deployment_slot(Some("specs")).await.unwrap();
    }

    #[tokio::test]
    async fn clearing_a_slot_is_a_no_op_when_it_was_never_set() {
        let pool = test_support::ephemeral_db_pool().await;
        let (o, _) = org(&pool, "acme", None).await;
        let r = repo_in(&pool, o).await;
        let store = PostgresWorkingAgreementDeclarationRepository::new(pool);
        store.clear_repo_slot(r, Some("proposal")).await.unwrap();
        store.set_repo_slot(r, Some("proposal"), "x").await.unwrap();
        store.clear_repo_slot(r, Some("proposal")).await.unwrap();
        assert!(store.repo_declaration(r).await.unwrap().rules.is_empty());
    }
}
