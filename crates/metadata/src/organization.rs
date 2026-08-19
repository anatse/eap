//! The org tree (P1-4, `P1-T3a`, `ARCHITECTURE.md` §4.4a) — a separate
//! trait from [`MetadataRepository`](crate::MetadataRepository) rather than
//! new methods bolted onto it: orgs are a distinct domain concept (a tree
//! of nodes `repository` rows merely point at via `org_id`), and §4.4a's
//! own note ("this keeps `MetadataRepository` unchanged — `get_repository`
//! and `list_permissions` resolve through the hierarchy internally") reads
//! as "repo lookups don't need to know about the tree," not "the tree
//! lives inside that trait."
//!
//! `path` is exposed as a plain `String` (the Postgres `ltree` column,
//! cast to `text`), not a dedicated newtype — nothing outside this module's
//! own queries needs to parse or construct one yet (P1-5's casbin walk
//! consumes [`list_ancestors`] directly, not raw path strings), and adding
//! one now would be validating a shape only this file ever produces.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, OrgId, OrgSlug, Result};
use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organization {
    pub id: OrgId,
    pub parent_id: Option<OrgId>,
    pub name: String,
    pub slug: OrgSlug,
    /// The materialized `ltree` path, dot-joined ancestor slugs
    /// (`acme.platform.backend`) — see the module doc for why this is a
    /// plain `String` rather than a validated newtype.
    pub path: String,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait OrganizationRepository: Send + Sync {
    /// `id` is caller-generated (`OrgId::generate()`), same reasoning as
    /// `MetadataRepository::create_repository`: it must be stored verbatim,
    /// not left for Postgres to mint. `parent_id: None` creates a root org.
    async fn create_organization(
        &self,
        id: OrgId,
        parent_id: Option<OrgId>,
        name: &str,
        slug: OrgSlug,
    ) -> Result<Organization>;
    async fn get_organization(&self, id: OrgId) -> Result<Organization>;
    /// Re-parents `id` — the `organization_cascade_path` trigger rewrites
    /// every descendant's `path` to match in the same statement.
    async fn move_organization(&self, id: OrgId, new_parent_id: Option<OrgId>) -> Result<Organization>;
    /// Changes `id`'s own slug in place (parent unchanged) — the same
    /// trigger rewrites descendants' paths, since their paths embed this
    /// org's slug too.
    async fn rename_organization(&self, id: OrgId, new_slug: OrgSlug) -> Result<Organization>;
    /// All nodes strictly below `id` in the tree, at any depth, root-first.
    async fn list_descendants(&self, id: OrgId) -> Result<Vec<Organization>>;
    /// All nodes strictly above `id` in the tree, root-first — the shape
    /// P1-5's most-specific-wins resolution walks.
    async fn list_ancestors(&self, id: OrgId) -> Result<Vec<Organization>>;
    /// Every root org (`parent_id IS NULL`) — the one entry point the org
    /// tree was missing before UI-3a: `list_descendants`/`list_ancestors`
    /// both need a starting `id` a caller must already know, but nothing
    /// let a caller discover which orgs exist at all in the first place.
    /// Same flat-sweep shape `list_all_repository_ids` (P3-3) already
    /// established for the analogous "no scoping to filter by yet" case —
    /// the HTTP route re-checks `Action::Read` per org, same as
    /// `repos::list_repos` does per repo.
    async fn list_root_organizations(&self) -> Result<Vec<Organization>>;
    /// NF-8 (`tasks/new_features_plan.md`): every organization, at any
    /// depth -- `list_root_organizations` alone means a caller who is
    /// only `Admin` on a *sub*-org (never a root) has no way to
    /// discover it exists at all, which is exactly the gap that made a
    /// naive "pick an org to create a repo in" dropdown unbuildable.
    /// Same flat-sweep, per-org `enforce` shape the REST route already
    /// uses for `list_root_organizations`.
    async fn list_all_organizations(&self) -> Result<Vec<Organization>>;
}

pub struct PostgresOrganizationRepository {
    pool: PgPool,
}

impl PostgresOrganizationRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type OrganizationRow = (uuid::Uuid, Option<uuid::Uuid>, String, String, String, DateTime<Utc>);

fn row_to_organization(row: OrganizationRow) -> Result<Organization> {
    Ok(Organization {
        id: OrgId::new(row.0),
        parent_id: row.1.map(OrgId::new),
        name: row.2,
        slug: OrgSlug::new(row.3)?,
        path: row.4,
        created_at: row.5,
    })
}

// sqlx 0.9 requires query strings to be `&'static str` (its SQL-injection
// guard rail), so the column list below is spelled out per query
// literally rather than composed once via `format!`, even though it's the
// same list every time.

#[async_trait]
impl OrganizationRepository for PostgresOrganizationRepository {
    async fn create_organization(
        &self,
        id: OrgId,
        parent_id: Option<OrgId>,
        name: &str,
        slug: OrgSlug,
    ) -> Result<Organization> {
        let row: OrganizationRow = sqlx::query_as(
            "INSERT INTO organization (id, parent_id, name, slug) VALUES ($1, $2, $3, $4) \
             RETURNING id, parent_id, name, slug, path::text, created_at",
        )
        .bind(id.as_uuid())
        .bind(parent_id.map(|p| p.as_uuid()))
        .bind(name)
        .bind(slug.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row)
    }

    async fn get_organization(&self, id: OrgId) -> Result<Organization> {
        let row: Option<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at FROM organization WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?)
    }

    async fn move_organization(&self, id: OrgId, new_parent_id: Option<OrgId>) -> Result<Organization> {
        let row: Option<OrganizationRow> = sqlx::query_as(
            "UPDATE organization SET parent_id = $1 WHERE id = $2 \
             RETURNING id, parent_id, name, slug, path::text, created_at",
        )
        .bind(new_parent_id.map(|p| p.as_uuid()))
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?)
    }

    async fn rename_organization(&self, id: OrgId, new_slug: OrgSlug) -> Result<Organization> {
        let row: Option<OrganizationRow> = sqlx::query_as(
            "UPDATE organization SET slug = $1 WHERE id = $2 \
             RETURNING id, parent_id, name, slug, path::text, created_at",
        )
        .bind(new_slug.as_str())
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?)
    }

    async fn list_descendants(&self, id: OrgId) -> Result<Vec<Organization>> {
        let org = self.get_organization(id).await?;
        let rows: Vec<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at FROM organization \
             WHERE path <@ $1::ltree AND id <> $2 ORDER BY path",
        )
        .bind(&org.path)
        .bind(id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_organization).collect()
    }

    async fn list_ancestors(&self, id: OrgId) -> Result<Vec<Organization>> {
        let org = self.get_organization(id).await?;
        let rows: Vec<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at FROM organization \
             WHERE path @> $1::ltree AND id <> $2 ORDER BY path",
        )
        .bind(&org.path)
        .bind(id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_organization).collect()
    }

    async fn list_root_organizations(&self) -> Result<Vec<Organization>> {
        let rows: Vec<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at FROM organization \
             WHERE parent_id IS NULL ORDER BY path",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_organization).collect()
    }

    async fn list_all_organizations(&self) -> Result<Vec<Organization>> {
        let rows: Vec<OrganizationRow> =
            sqlx::query_as("SELECT id, parent_id, name, slug, path::text, created_at FROM organization ORDER BY path")
                .fetch_all(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_organization).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_slug(prefix: &str) -> OrgSlug {
        OrgSlug::new(format!("{prefix}_{}", uuid::Uuid::new_v4().simple())).unwrap()
    }

    #[tokio::test]
    async fn create_then_get_organization_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);
        let slug = unique_slug("acme");

        let id = OrgId::generate();
        let created = repo.create_organization(id, None, "Acme", slug.clone()).await.unwrap();
        assert_eq!(created.id, id);
        assert_eq!(created.parent_id, None);
        assert_eq!(created.name, "Acme");
        assert_eq!(created.slug, slug);
        assert_eq!(created.path, slug.as_str());

        let fetched = repo.get_organization(id).await.unwrap();
        assert_eq!(fetched, created);
    }

    #[tokio::test]
    async fn get_organization_on_unknown_id_returns_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let err = repo.get_organization(OrgId::generate()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn child_path_is_parent_path_dot_joined_with_its_own_slug() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);
        let parent_slug = unique_slug("parent");
        let child_slug = unique_slug("child");

        let parent_id = OrgId::generate();
        let parent = repo.create_organization(parent_id, None, "Parent", parent_slug.clone()).await.unwrap();
        let child_id = OrgId::generate();
        let child = repo.create_organization(child_id, Some(parent_id), "Child", child_slug.clone()).await.unwrap();

        assert_eq!(child.path, format!("{}.{}", parent.path, child_slug));
    }

    #[tokio::test]
    async fn create_with_an_unknown_parent_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let err = repo
            .create_organization(OrgId::generate(), Some(OrgId::generate()), "Orphan", unique_slug("orphan"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected the path-maintenance trigger's own error, got {err:?}");
    }

    #[tokio::test]
    async fn sibling_orgs_cannot_share_a_slug() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);
        let slug = unique_slug("dup");

        let parent_id = OrgId::generate();
        repo.create_organization(parent_id, None, "Parent", unique_slug("parent")).await.unwrap();
        repo.create_organization(OrgId::generate(), Some(parent_id), "First", slug.clone()).await.unwrap();

        let err = repo
            .create_organization(OrgId::generate(), Some(parent_id), "Second", slug)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a uniqueness violation, got {err:?}");
    }

    /// P1-4's core proof point, verbatim from the task's DoD: "moving a
    /// subgroup rewrites all descendants' paths." Builds a 3-level tree,
    /// moves the middle node under an unrelated new parent, and confirms
    /// every descendant (not just the moved node itself) picked up the new
    /// ancestor prefix.
    #[tokio::test]
    async fn moving_a_subgroup_rewrites_every_descendants_path() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let acme = OrgId::generate();
        repo.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let platform = OrgId::generate();
        let platform_org =
            repo.create_organization(platform, Some(acme), "Platform", unique_slug("platform")).await.unwrap();
        let backend = OrgId::generate();
        repo.create_organization(backend, Some(platform), "Backend", unique_slug("backend")).await.unwrap();

        let widgets = OrgId::generate();
        let widgets_org = repo.create_organization(widgets, None, "Widgets", unique_slug("widgets")).await.unwrap();

        // Move `platform` (and, transitively, `backend`) under `widgets`.
        let moved = repo.move_organization(platform, Some(widgets)).await.unwrap();
        assert_eq!(moved.path, format!("{}.{}", widgets_org.path, platform_org.slug));

        let backend_after = repo.get_organization(backend).await.unwrap();
        assert_eq!(
            backend_after.path,
            format!("{}.{}", moved.path, backend_after.slug),
            "the grandchild's path should reflect the new ancestor, not just the direct child's"
        );

        // acme no longer has platform as a descendant; widgets does.
        let acme_descendants = repo.list_descendants(acme).await.unwrap();
        assert!(acme_descendants.is_empty(), "platform should no longer be under acme after the move");
        let widgets_descendant_ids: Vec<OrgId> = repo.list_descendants(widgets).await.unwrap().iter().map(|o| o.id).collect();
        assert_eq!(widgets_descendant_ids, vec![platform, backend], "descendants should be root-first ordered");
    }

    #[tokio::test]
    async fn renaming_an_org_rewrites_its_own_and_its_descendants_paths() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let parent = OrgId::generate();
        repo.create_organization(parent, None, "Parent", unique_slug("parent")).await.unwrap();
        let child = OrgId::generate();
        repo.create_organization(child, Some(parent), "Child", unique_slug("child")).await.unwrap();
        let grandchild = OrgId::generate();
        repo.create_organization(grandchild, Some(child), "Grandchild", unique_slug("grandchild")).await.unwrap();

        let new_slug = unique_slug("renamed");
        let renamed = repo.rename_organization(child, new_slug.clone()).await.unwrap();
        assert!(renamed.path.ends_with(new_slug.as_str()));

        let grandchild_after = repo.get_organization(grandchild).await.unwrap();
        assert!(
            grandchild_after.path.starts_with(&renamed.path),
            "grandchild's path {:?} should still be rooted under the renamed parent {:?}",
            grandchild_after.path,
            renamed.path
        );
    }

    #[tokio::test]
    async fn list_ancestors_returns_the_root_first_chain_excluding_self() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let acme = OrgId::generate();
        repo.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let platform = OrgId::generate();
        repo.create_organization(platform, Some(acme), "Platform", unique_slug("platform")).await.unwrap();
        let backend = OrgId::generate();
        repo.create_organization(backend, Some(platform), "Backend", unique_slug("backend")).await.unwrap();

        let ancestors: Vec<OrgId> = repo.list_ancestors(backend).await.unwrap().iter().map(|o| o.id).collect();
        assert_eq!(ancestors, vec![acme, platform]);

        let root_ancestors = repo.list_ancestors(acme).await.unwrap();
        assert!(root_ancestors.is_empty(), "a root org has no ancestors");
    }

    #[tokio::test]
    async fn list_root_organizations_returns_only_parentless_nodes() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let acme = OrgId::generate();
        repo.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let globex = OrgId::generate();
        repo.create_organization(globex, None, "Globex", unique_slug("globex")).await.unwrap();
        // A child of a root must not itself show up as a root.
        let platform = OrgId::generate();
        repo.create_organization(platform, Some(acme), "Platform", unique_slug("platform")).await.unwrap();

        // `ephemeral_db_pool` is one real database shared by every test in
        // this binary (memoized, not recreated per test — see its own
        // doc), and tests run concurrently by default, so other tests'
        // own root orgs are real, expected noise here -- checked by
        // membership, not an exact count.
        let roots: Vec<OrgId> = repo.list_root_organizations().await.unwrap().iter().map(|o| o.id).collect();
        assert!(roots.contains(&acme), "expected acme among the roots, got {roots:?}");
        assert!(roots.contains(&globex), "expected globex among the roots, got {roots:?}");
        assert!(!roots.contains(&platform), "a child org must not be listed as a root");
    }

    /// NF-8: unlike `list_root_organizations`, a sub-org with no root of
    /// its own visible to the caller must still be discoverable.
    #[tokio::test]
    async fn list_all_organizations_includes_a_sub_org_a_roots_only_listing_would_miss() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let acme = OrgId::generate();
        repo.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let platform = OrgId::generate();
        repo.create_organization(platform, Some(acme), "Platform", unique_slug("platform")).await.unwrap();

        let all: Vec<OrgId> = repo.list_all_organizations().await.unwrap().iter().map(|o| o.id).collect();
        assert!(all.contains(&acme), "expected the root among all orgs, got {all:?}");
        assert!(all.contains(&platform), "expected the sub-org among all orgs -- list_root_organizations alone would have missed it, got {all:?}");
    }
}
