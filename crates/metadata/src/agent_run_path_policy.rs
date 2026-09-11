//! `AGENT_RUN_PATH_POLICY` (`repo-scoped-agent-path-policy` task 1.1,
//! `db/changelogs/0102`, REQ-AEP-002). Which path globs a LOW/MEDIUM-risk
//! Agent Run may write is resolved across the same three levels the working
//! agreement and agent-write-trace policy already use — repository overrides
//! organization overrides deployment, nearest organization ancestor wins.
//!
//! The fallback when nothing is declared anywhere is the *caller-supplied*
//! deployment default (today: `APP_AGENT_RUN_ALLOWED_PATH_GLOBS`, read once
//! at server boot into `agentgw::AgentRunPathPolicyConfig`) — this module has
//! no opinion of its own about what that default is, it only resolves rows.

use async_trait::async_trait;

use common::{Error, OrgId, RepoId, Result};
use sqlx::PgPool;

/// Where a resolved [`ResolvedPathPolicy`] value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathPolicySource {
    /// A row on the repository itself.
    Repository,
    /// A row on an organization node; the string is that node's `ltree`
    /// path, so a reader can tell which ancestor set it.
    Organization(String),
    /// The single deployment-wide row.
    Deployment,
    /// No row at any level — the caller's own default was used.
    Default,
}

impl PathPolicySource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Organization(_) => "organization",
            Self::Deployment => "deployment",
            Self::Default => "default",
        }
    }
}

/// The effective allowed-path-glob list for one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPathPolicy {
    pub allowed_path_globs: Vec<String>,
    pub source: PathPolicySource,
}

#[async_trait]
pub trait AgentRunPathPolicyRepository: Send + Sync {
    /// The effective globs for `repo_id`: its own row, else the nearest
    /// organization ancestor's row, else the deployment row, else `default`
    /// (the caller's own fallback, unrelated to any DB row).
    async fn resolve_for(&self, repo_id: RepoId, default: &[String]) -> Result<ResolvedPathPolicy>;

    async fn set_repo(&self, repo_id: RepoId, allowed_path_globs: &[String], updated_by: Option<&str>) -> Result<()>;
    async fn set_org(&self, org_id: OrgId, allowed_path_globs: &[String], updated_by: Option<&str>) -> Result<()>;
    async fn set_deployment(&self, allowed_path_globs: &[String], updated_by: Option<&str>) -> Result<()>;

    async fn clear_repo(&self, repo_id: RepoId) -> Result<()>;
    async fn clear_org(&self, org_id: OrgId) -> Result<()>;
    async fn clear_deployment(&self) -> Result<()>;
}

pub struct PostgresAgentRunPathPolicyRepository {
    pool: PgPool,
}

impl PostgresAgentRunPathPolicyRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AgentRunPathPolicyRepository for PostgresAgentRunPathPolicyRepository {
    async fn resolve_for(&self, repo_id: RepoId, default: &[String]) -> Result<ResolvedPathPolicy> {
        if let Some((allowed_path_globs,)) = sqlx::query_as::<_, (Vec<String>,)>(
            "SELECT allowed_path_globs FROM agent_run_path_policy WHERE scope = 'repository' AND repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        {
            return Ok(ResolvedPathPolicy { allowed_path_globs, source: PathPolicySource::Repository });
        }

        // Nearest real organization ancestor with a row. `o.repo_id IS
        // NULL` skips the synthetic per-repository nodes `organization`
        // also holds (changelog 0039).
        if let Some((path, allowed_path_globs)) = sqlx::query_as::<_, (String, Vec<String>)>(
            "SELECT o.path::text, p.allowed_path_globs \
             FROM repository r \
             JOIN organization ro ON ro.id = r.org_id \
             JOIN organization o ON o.path @> ro.path AND o.repo_id IS NULL \
             JOIN agent_run_path_policy p ON p.scope = 'organization' AND p.org_id = o.id \
             WHERE r.id = $1 \
             ORDER BY nlevel(o.path) DESC \
             LIMIT 1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        {
            return Ok(ResolvedPathPolicy { allowed_path_globs, source: PathPolicySource::Organization(path) });
        }

        if let Some((allowed_path_globs,)) =
            sqlx::query_as::<_, (Vec<String>,)>("SELECT allowed_path_globs FROM agent_run_path_policy WHERE scope = 'deployment'")
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?
        {
            return Ok(ResolvedPathPolicy { allowed_path_globs, source: PathPolicySource::Deployment });
        }

        Ok(ResolvedPathPolicy { allowed_path_globs: default.to_vec(), source: PathPolicySource::Default })
    }

    async fn set_repo(&self, repo_id: RepoId, allowed_path_globs: &[String], updated_by: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_run_path_policy (scope, repo_id, allowed_path_globs, updated_by) VALUES ('repository', $1, $2, $3) \
             ON CONFLICT (repo_id) WHERE scope = 'repository' DO UPDATE SET allowed_path_globs = EXCLUDED.allowed_path_globs, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(allowed_path_globs)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn set_org(&self, org_id: OrgId, allowed_path_globs: &[String], updated_by: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_run_path_policy (scope, org_id, allowed_path_globs, updated_by) VALUES ('organization', $1, $2, $3) \
             ON CONFLICT (org_id) WHERE scope = 'organization' DO UPDATE SET allowed_path_globs = EXCLUDED.allowed_path_globs, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(org_id.as_uuid())
        .bind(allowed_path_globs)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn set_deployment(&self, allowed_path_globs: &[String], updated_by: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO agent_run_path_policy (scope, allowed_path_globs, updated_by) VALUES ('deployment', $1, $2) \
             ON CONFLICT ((true)) WHERE scope = 'deployment' DO UPDATE SET allowed_path_globs = EXCLUDED.allowed_path_globs, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(allowed_path_globs)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_repo(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM agent_run_path_policy WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_org(&self, org_id: OrgId) -> Result<()> {
        sqlx::query("DELETE FROM agent_run_path_policy WHERE scope = 'organization' AND org_id = $1")
            .bind(org_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_deployment(&self) -> Result<()> {
        sqlx::query("DELETE FROM agent_run_path_policy WHERE scope = 'deployment'")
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

    fn globs(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }

    async fn org(pool: &PgPool, parent: Option<OrgId>) -> (OrgId, String) {
        use crate::OrganizationRepository;
        let repo = crate::PostgresOrganizationRepository::new(pool.clone());
        let id = OrgId::generate();
        let slug = format!("arpp_{}", id.as_uuid().simple());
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
    async fn absent_everywhere_resolves_to_the_callers_own_default() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentRunPathPolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        let default = globs(&["**/src/**", "**/tests/**"]);
        let resolved = store.resolve_for(repo_id, &default).await.unwrap();
        assert_eq!(resolved, ResolvedPathPolicy { allowed_path_globs: default, source: PathPolicySource::Default });
    }

    #[tokio::test]
    async fn the_repository_row_wins_over_its_organization_and_deployment() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentRunPathPolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_deployment(&globs(&["**/src/**"]), Some("op")).await.unwrap();
        store.set_org(org_id, &globs(&["**/src/**", "**/tests/**"]), Some("op")).await.unwrap();
        store.set_repo(repo_id, &globs(&["**/src/**", "**/tests/**", "Makefile"]), Some("owner")).await.unwrap();

        let resolved = store.resolve_for(repo_id, &globs(&["**/src/**"])).await.unwrap();
        assert_eq!(resolved, ResolvedPathPolicy { allowed_path_globs: globs(&["**/src/**", "**/tests/**", "Makefile"]), source: PathPolicySource::Repository });

        // Cleanup: deployment row leaks across tests on the shared pool.
        store.clear_deployment().await.unwrap();
    }

    #[tokio::test]
    async fn the_nearest_organization_ancestor_wins_when_the_repository_has_no_row() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentRunPathPolicyRepository::new(pool.clone());
        let (parent_id, _) = org(&pool, None).await;
        let (child_id, child_slug) = org(&pool, Some(parent_id)).await;
        let repo_id = repo_in(&pool, child_id).await;

        store.set_org(parent_id, &globs(&["**/src/**"]), None).await.unwrap();
        store.set_org(child_id, &globs(&["**/src/**", "docs/**"]), None).await.unwrap();

        let resolved = store.resolve_for(repo_id, &globs(&["**/src/**"])).await.unwrap();
        assert_eq!(resolved.allowed_path_globs, globs(&["**/src/**", "docs/**"]));
        match resolved.source {
            PathPolicySource::Organization(path) => assert!(path.ends_with(&child_slug), "expected the child org's own path, got {path}"),
            other => panic!("expected an organization source, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_deployment_row_applies_when_no_repository_or_organization_row_exists() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentRunPathPolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_deployment(&globs(&["**/src/**", "docs/**"]), Some("op")).await.unwrap();
        let resolved = store.resolve_for(repo_id, &globs(&["**/src/**"])).await.unwrap();
        assert_eq!(resolved, ResolvedPathPolicy { allowed_path_globs: globs(&["**/src/**", "docs/**"]), source: PathPolicySource::Deployment });
        store.clear_deployment().await.unwrap();
    }

    #[tokio::test]
    async fn clearing_the_repository_row_falls_back_to_the_next_level() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentRunPathPolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_org(org_id, &globs(&["**/src/**", "docs/**"]), None).await.unwrap();
        store.set_repo(repo_id, &globs(&["**/src/**"]), None).await.unwrap();
        assert_eq!(store.resolve_for(repo_id, &globs(&["**/src/**"])).await.unwrap().source, PathPolicySource::Repository);

        store.clear_repo(repo_id).await.unwrap();
        let resolved = store.resolve_for(repo_id, &globs(&["**/src/**"])).await.unwrap();
        assert_eq!(resolved.allowed_path_globs, globs(&["**/src/**", "docs/**"]));
        assert!(matches!(resolved.source, PathPolicySource::Organization(_)));
    }

    #[tokio::test]
    async fn set_repo_upserts_in_place() {
        let _guard = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let store = PostgresAgentRunPathPolicyRepository::new(pool.clone());
        let (org_id, _) = org(&pool, None).await;
        let repo_id = repo_in(&pool, org_id).await;

        store.set_repo(repo_id, &globs(&["**/src/**"]), Some("a")).await.unwrap();
        store.set_repo(repo_id, &globs(&["**/src/**", "docs/**"]), Some("b")).await.unwrap();

        let rows: (i64,) = sqlx::query_as("SELECT count(*) FROM agent_run_path_policy WHERE scope = 'repository' AND repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows.0, 1);
        assert_eq!(store.resolve_for(repo_id, &[]).await.unwrap().allowed_path_globs, globs(&["**/src/**", "docs/**"]));
    }
}
