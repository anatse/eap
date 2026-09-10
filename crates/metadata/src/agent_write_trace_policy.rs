//! `AGENT_WRITE_TRACE_POLICY` (`agent-writes-carry-their-trace` task 1.5,
//! `db/changelogs/0099`, REQ-AGENT-SDD-035). Whether an agent-token
//! repository write must carry its Agent Run + adopted-task trace is a
//! setting resolved across the same three levels the working agreement
//! uses — repository overrides organization overrides deployment, nearest
//! organization ancestor wins.
//!
//! The default when nothing is declared anywhere is **require the trace**.
//! That is [`ResolvedTracePolicy`]'s fallback here, deliberately not a
//! column DEFAULT, so "absent" and "explicitly required" stay
//! distinguishable — the enforcement path writes the resolved value *and*
//! its source into the write's provenance, so a repository that turned the
//! requirement off is visible rather than silent.

use async_trait::async_trait;

use common::{Error, OrgId, RepoId, Result};
use sqlx::PgPool;

/// Where a resolved [`ResolvedTracePolicy`] value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TracePolicySource {
    /// A row on the repository itself.
    Repository,
    /// A row on an organization node; the string is that node's `ltree`
    /// path, so a reader can tell which ancestor set it.
    Organization(String),
    /// The single deployment-wide row.
    Deployment,
    /// No row at any level — the fallback (`required = true`).
    Default,
}

impl TracePolicySource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Organization(_) => "organization",
            Self::Deployment => "deployment",
            Self::Default => "default",
        }
    }
}

/// The effective trace requirement for one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTracePolicy {
    pub required: bool,
    pub source: TracePolicySource,
}

#[async_trait]
pub trait AgentWriteTracePolicyRepository: Send + Sync {
    /// The effective requirement for `repo_id`: its own row, else the
    /// nearest organization ancestor's row, else the deployment row, else
    /// the built-in `require` fallback.
    async fn resolve_for(&self, repo_id: RepoId) -> Result<ResolvedTracePolicy>;

    async fn set_repo(&self, repo_id: RepoId, required: bool, updated_by: Option<&str>) -> Result<()>;
    async fn set_org(&self, org_id: OrgId, required: bool, updated_by: Option<&str>) -> Result<()>;
    async fn set_deployment(&self, required: bool, updated_by: Option<&str>) -> Result<()>;

    async fn clear_repo(&self, repo_id: RepoId) -> Result<()>;
    async fn clear_org(&self, org_id: OrgId) -> Result<()>;
    async fn clear_deployment(&self) -> Result<()>;
}

pub struct PostgresAgentWriteTracePolicyRepository {
    pool: PgPool,
}

impl PostgresAgentWriteTracePolicyRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AgentWriteTracePolicyRepository for PostgresAgentWriteTracePolicyRepository {
    async fn resolve_for(&self, repo_id: RepoId) -> Result<ResolvedTracePolicy> {
        if let Some((required,)) = sqlx::query_as::<_, (bool,)>("SELECT required FROM agent_write_trace_policy WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
        {
            return Ok(ResolvedTracePolicy { required, source: TracePolicySource::Repository });
        }

        // Nearest real organization ancestor with a row. `o.repo_id IS
        // NULL` skips the synthetic per-repository nodes `organization`
        // also holds (changelog 0039).
        if let Some((path, required)) = sqlx::query_as::<_, (String, bool)>(
            "SELECT o.path::text, p.required \
             FROM repository r \
             JOIN organization ro ON ro.id = r.org_id \
             JOIN organization o ON o.path @> ro.path AND o.repo_id IS NULL \
             JOIN agent_write_trace_policy p ON p.scope = 'organization' AND p.org_id = o.id \
             WHERE r.id = $1 \
             ORDER BY nlevel(o.path) DESC \
             LIMIT 1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        {
            return Ok(ResolvedTracePolicy { required, source: TracePolicySource::Organization(path) });
        }

        if let Some((required,)) = sqlx::query_as::<_, (bool,)>("SELECT required FROM agent_write_trace_policy WHERE scope = 'deployment'")
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?
        {
            return Ok(ResolvedTracePolicy { required, source: TracePolicySource::Deployment });
        }

        Ok(ResolvedTracePolicy { required: true, source: TracePolicySource::Default })
    }

    async fn set_repo(&self, repo_id: RepoId, required: bool, updated_by: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_write_trace_policy (scope, repo_id, required, updated_by) VALUES ('repository', $1, $2, $3) \
             ON CONFLICT (repo_id) WHERE scope = 'repository' DO UPDATE SET required = EXCLUDED.required, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(required)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn set_org(&self, org_id: OrgId, required: bool, updated_by: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_write_trace_policy (scope, org_id, required, updated_by) VALUES ('organization', $1, $2, $3) \
             ON CONFLICT (org_id) WHERE scope = 'organization' DO UPDATE SET required = EXCLUDED.required, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(org_id.as_uuid())
        .bind(required)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn set_deployment(&self, required: bool, updated_by: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_write_trace_policy (scope, required, updated_by) VALUES ('deployment', $1, $2) \
             ON CONFLICT ((true)) WHERE scope = 'deployment' DO UPDATE SET required = EXCLUDED.required, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(required)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_repo(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM agent_write_trace_policy WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_org(&self, org_id: OrgId) -> Result<()> {
        sqlx::query("DELETE FROM agent_write_trace_policy WHERE scope = 'organization' AND org_id = $1")
            .bind(org_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_deployment(&self) -> Result<()> {
        sqlx::query("DELETE FROM agent_write_trace_policy WHERE scope = 'deployment'")
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use common::OrgSlug;

    // The deployment scope is a single global row on the shared
    // `ephemeral_db_pool`; a test that sets it and a test that asserts its
    // absence cannot run at the same time. Every test here takes this lock.
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn org(pool: &PgPool, parent: Option<OrgId>) -> (OrgId, String) {
        use crate::OrganizationRepository;
        let repo = crate::PostgresOrganizationRepository::new(pool.clone());
        let id = OrgId::generate();
        let slug = format!("twp_{}", id.as_uuid().simple());
        repo.create_organization(id, parent, &slug, OrgSlug::new(slug.clone()).unwrap()).await.unwrap();
        (id, slug)
    }

    async fn repo_in(pool: &PgPool, org_id: OrgId) -> RepoId {
        use crate::MetadataRepository;
        let meta = crate::PostgresMetadataRepository::new(pool.clone());
        let id = RepoId::generate();
        meta.create_repository(id, common::RepoPath::new(format!("r-{}", id.as_uuid().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        id
    }

    #[tokio::test]
    async fn absent_everywhere_resolves_to_required_via_the_default_fallback() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentWriteTracePolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        let resolved = store.resolve_for(repo_id).await.unwrap();
        assert_eq!(resolved, ResolvedTracePolicy { required: true, source: TracePolicySource::Default });
    }

    #[tokio::test]
    async fn the_repository_row_wins_over_its_organization_and_deployment() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentWriteTracePolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_deployment(true, Some("op")).await.unwrap();
        store.set_org(org_id, true, Some("op")).await.unwrap();
        store.set_repo(repo_id, false, Some("owner")).await.unwrap();

        let resolved = store.resolve_for(repo_id).await.unwrap();
        assert_eq!(resolved, ResolvedTracePolicy { required: false, source: TracePolicySource::Repository });

        // Cleanup: deployment row leaks across tests on the shared pool.
        store.clear_deployment().await.unwrap();
    }

    #[tokio::test]
    async fn the_nearest_organization_ancestor_wins_when_the_repository_has_no_row() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentWriteTracePolicyRepository::new(pool.clone());
        let (parent_id, _) = org(&pool, None).await;
        let (child_id, child_slug) = org(&pool, Some(parent_id)).await;
        let repo_id = repo_in(&pool, child_id).await;

        store.set_org(parent_id, false, None).await.unwrap();
        store.set_org(child_id, true, None).await.unwrap();

        let resolved = store.resolve_for(repo_id).await.unwrap();
        assert!(resolved.required);
        match resolved.source {
            TracePolicySource::Organization(path) => assert!(path.ends_with(&child_slug), "expected the child org's own path, got {path}"),
            other => panic!("expected an organization source, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_deployment_row_applies_when_no_repository_or_organization_row_exists() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentWriteTracePolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_deployment(false, Some("op")).await.unwrap();
        let resolved = store.resolve_for(repo_id).await.unwrap();
        assert_eq!(resolved, ResolvedTracePolicy { required: false, source: TracePolicySource::Deployment });
        store.clear_deployment().await.unwrap();
    }

    #[tokio::test]
    async fn clearing_the_repository_row_falls_back_to_the_next_level() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentWriteTracePolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_org(org_id, false, None).await.unwrap();
        store.set_repo(repo_id, true, None).await.unwrap();
        assert_eq!(store.resolve_for(repo_id).await.unwrap().source, TracePolicySource::Repository);

        store.clear_repo(repo_id).await.unwrap();
        let resolved = store.resolve_for(repo_id).await.unwrap();
        assert!(!resolved.required);
        assert!(matches!(resolved.source, TracePolicySource::Organization(_)));
    }

    #[tokio::test]
    async fn set_repo_upserts_in_place() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentWriteTracePolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_repo(repo_id, true, Some("a")).await.unwrap();
        store.set_repo(repo_id, false, Some("b")).await.unwrap();

        let rows: (i64,) = sqlx::query_as("SELECT count(*) FROM agent_write_trace_policy WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows.0, 1);
        assert!(!store.resolve_for(repo_id).await.unwrap().required);
    }
}
