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
use common::{Error, OrgId, OrgSlug, RepoId, Result};
use sqlx::PgPool;

/// Phase 9, task 9a-0 (`tasks/phase-9-context.md` decision D1): replaces
/// the old `is_project: bool` with a typed node kind. `is_project = true`
/// meant exactly [`OrgKind::System`] -- a node that owns specs and, later,
/// cross-repository composition (`system_repository`, 9a-1). `Group` is
/// not new behavior, just a name reserved for a plain department/grouping
/// node -- the same thing `is_project = false` already meant, spelled out
/// rather than left as "not a project." Never consulted by authorization
/// -- role bindings work identically on every org node regardless of
/// kind, same as `is_project` before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgKind {
    Organization,
    Group,
    System,
}

impl OrgKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            OrgKind::Organization => "ORGANIZATION",
            OrgKind::Group => "GROUP",
            OrgKind::System => "SYSTEM",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "ORGANIZATION" => Ok(OrgKind::Organization),
            "GROUP" => Ok(OrgKind::Group),
            "SYSTEM" => Ok(OrgKind::System),
            other => Err(Error::Other(format!("unknown organization.kind {other:?} in a stored row"))),
        }
    }
}

/// Whether managed workers of this organization write the detailed run journal, and for how many days it is kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentRunJournalSettings {
    pub enabled: bool,
    pub retention_days: i32,
}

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
    /// `organization.kind` (`0063-organization-kind.sql`, superseding the
    /// old `is_project` boolean -- see [`OrgKind`]'s own doc). Defaults
    /// to `Organization`.
    pub kind: OrgKind,
    /// The "project architecture" artifact the original "Project" idea
    /// named — free text/markdown, for both AI and human readers. `None`
    /// until an admin writes one. Only meaningful on a `System` node, but
    /// stored unconditionally, same as before.
    pub architecture_doc: Option<String>,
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
    /// org's slug too. Returns [`Error::Conflict`] (not a bare `Other`,
    /// which `apps/server` would otherwise surface as an opaque `500`)
    /// when `new_slug` collides with a sibling's own slug -- the unique
    /// indexes `organization_parent_slug_key`/`organization_root_slug_key`
    /// (`0007-organization.sql`) are what actually enforce this.
    async fn rename_organization(&self, id: OrgId, new_slug: OrgSlug) -> Result<Organization>;
    /// Changes `id`'s own display `name` in place -- everything else
    /// (`slug`, `parent_id`, `path`) untouched. Backlog item 5: before
    /// this method existed, `PatchOrgRequest` had no `name` field at all,
    /// so the UI's "rename" dialog could only ever change the *slug* --
    /// this is the method that actually changes what the user means by
    /// "rename." `new_name` is caller-validated (non-empty after
    /// trimming, a sane max length) in `apps/server::orgs::patch_org`
    /// before this is ever called, the same split `parse_kind` already
    /// established (caller-shape validation is a `400`, not this crate's
    /// problem).
    async fn set_name(&self, id: OrgId, new_name: &str) -> Result<Organization>;
    /// Sets `kind`/`architecture_doc` in place — deliberately its own
    /// narrow method, not folded into `rename_organization` (a different
    /// real operation on a different pair of fields, the same "one
    /// focused method per real operation" split this crate's other
    /// repositories already follow).
    async fn update_project_fields(&self, id: OrgId, kind: OrgKind, architecture_doc: Option<&str>) -> Result<Organization>;
    /// The organization's detailed-journal setting (`agent-run-journal`, REQ-ARJ-001).
    async fn journal_settings(&self, id: OrgId) -> Result<AgentRunJournalSettings>;
    /// Replaces it. `retention_days` outside 1..=365 is `InvalidInput`. A run already under way keeps the value it was created with.
    async fn set_journal_settings(&self, id: OrgId, settings: AgentRunJournalSettings) -> Result<AgentRunJournalSettings>;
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

    /// NF-25: the synthetic per-repo node a repo-scoped role binding
    /// attaches to (`organization.repo_id`) -- `None` if this repository
    /// has never had one created. See `db/changelogs/0039-...`'s own doc
    /// for the "deepest ltree label" design this is part of.
    async fn find_repo_node(&self, repo_id: RepoId) -> Result<Option<Organization>>;
    /// Idempotently ensures a synthetic node exists for `repo_id`, parented
    /// at `parent_org_id` (the repository's own real `org_id`) -- creates
    /// it on the first repo-scoped binding for this repo, returns the
    /// existing node on every later call. Never re-parents an existing
    /// node even if `parent_org_id` differs from what's stored: the node's
    /// parent tracks the repo's org as of *first use*, not live -- if a
    /// repo is later moved to a different org, its existing repo-scoped
    /// bindings staying where they are (rather than silently migrating) is
    /// the conservative default; re-scoping is a separate operation this
    /// task does not build.
    async fn get_or_create_repo_node(&self, repo_id: RepoId, parent_org_id: OrgId) -> Result<Organization>;
    /// Deletes a repo's synthetic node once it has no `org_role_binding`
    /// rows left (cascading -- there are none by construction at that
    /// point) -- called after every repo-scoped binding deletion so the
    /// table doesn't accumulate empty nodes. A no-op, not an error, if
    /// bindings remain or no node exists at all.
    async fn delete_repo_node_if_no_bindings_remain(&self, repo_id: RepoId) -> Result<()>;

    /// Backlog item 3: deletes org `id` outright. Everything else that
    /// references it cascades away by FK already (role bindings, branch
    /// protection defaults, task reference patterns, ...) -- what this
    /// method itself refuses, each with [`Error::Conflict`] naming which
    /// condition tripped, rather than a silent cascade that could destroy
    /// a subtree or orphan a repository in one click:
    ///
    /// - `id` has any child organization (`parent_id = id`) -- the caller
    ///   deletes children first, so a whole subtree is never destroyed by
    ///   one request.
    /// - any `repository` row still has `org_id = id` -- repositories
    ///   must never be orphaned; move or delete them first.
    /// - `id` is itself a synthetic per-repo node (`organization.repo_id
    ///   IS NOT NULL`, `0039-repo-scoped-role-binding.sql`) -- those are
    ///   managed by [`delete_repo_node_if_no_bindings_remain`], not by
    ///   hand.
    async fn delete_organization(&self, id: OrgId) -> Result<()>;
}

pub struct PostgresOrganizationRepository {
    pool: PgPool,
}

impl PostgresOrganizationRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type OrganizationRow = (uuid::Uuid, Option<uuid::Uuid>, String, String, String, DateTime<Utc>, String, Option<String>);

fn row_to_organization(row: OrganizationRow) -> Result<Organization> {
    Ok(Organization {
        id: OrgId::new(row.0),
        parent_id: row.1.map(OrgId::new),
        name: row.2,
        slug: OrgSlug::new(row.3)?,
        path: row.4,
        created_at: row.5,
        kind: OrgKind::parse(&row.6)?,
        architecture_doc: row.7,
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
             RETURNING id, parent_id, name, slug, path::text, created_at, kind, architecture_doc",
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
            "SELECT id, parent_id, name, slug, path::text, created_at, kind, architecture_doc FROM organization WHERE id = $1",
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
             RETURNING id, parent_id, name, slug, path::text, created_at, kind, architecture_doc",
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
             RETURNING id, parent_id, name, slug, path::text, created_at, kind, architecture_doc",
        )
        .bind(new_slug.as_str())
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            // Backlog item 5's own defect: a sibling already owning
            // `new_slug` used to surface as a bare `Error::Other`, which
            // `apps/server::orgs::error_response` maps to an opaque `500`
            // -- same pattern `ssh_key::register` already established for
            // its own unique-violation constraint.
            match e.as_database_error().and_then(|d| d.constraint()) {
                Some("organization_parent_slug_key") | Some("organization_root_slug_key") => {
                    Error::Conflict(format!("an organization with slug {new_slug:?} already exists among this node's siblings"))
                }
                _ => Error::Other(e.to_string()),
            }
        })?;

        row_to_organization(row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?)
    }

    async fn set_name(&self, id: OrgId, new_name: &str) -> Result<Organization> {
        let row: Option<OrganizationRow> = sqlx::query_as(
            "UPDATE organization SET name = $1 WHERE id = $2 \
             RETURNING id, parent_id, name, slug, path::text, created_at, kind, architecture_doc",
        )
        .bind(new_name)
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?)
    }

    async fn update_project_fields(&self, id: OrgId, kind: OrgKind, architecture_doc: Option<&str>) -> Result<Organization> {
        let row: Option<OrganizationRow> = sqlx::query_as(
            "UPDATE organization SET kind = $1, architecture_doc = $2 WHERE id = $3 \
             RETURNING id, parent_id, name, slug, path::text, created_at, kind, architecture_doc",
        )
        .bind(kind.as_str())
        .bind(architecture_doc)
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?)
    }

    async fn journal_settings(&self, id: OrgId) -> Result<AgentRunJournalSettings> {
        let row: Option<(bool, i32)> = sqlx::query_as("SELECT agent_run_journal_enabled, agent_run_journal_retention_days FROM organization WHERE id = $1")
            .bind(id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let (enabled, retention_days) = row.ok_or_else(|| Error::NotFound(format!("organization {id}")))?;
        Ok(AgentRunJournalSettings { enabled, retention_days })
    }

    async fn set_journal_settings(&self, id: OrgId, settings: AgentRunJournalSettings) -> Result<AgentRunJournalSettings> {
        if !(1..=365).contains(&settings.retention_days) {
            return Err(Error::InvalidInput("journal retention must be between 1 and 365 days".to_owned()));
        }
        let updated = sqlx::query("UPDATE organization SET agent_run_journal_enabled = $2, agent_run_journal_retention_days = $3 WHERE id = $1")
            .bind(id.as_uuid())
            .bind(settings.enabled)
            .bind(settings.retention_days)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if updated.rows_affected() == 0 {
            return Err(Error::NotFound(format!("organization {id}")));
        }
        Ok(settings)
    }

    async fn list_descendants(&self, id: OrgId) -> Result<Vec<Organization>> {
        let org = self.get_organization(id).await?;
        let rows: Vec<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at, kind, architecture_doc FROM organization \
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
            "SELECT id, parent_id, name, slug, path::text, created_at, kind, architecture_doc FROM organization \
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
        // NF-25: `repo_id IS NULL` excludes synthetic per-repo nodes
        // (`get_or_create_repo_node`) -- they are never a root anyway
        // (`organization_repo_node_has_parent`'s own CHECK), but every
        // "enumerate everything" query gets the filter explicitly rather
        // than leaning on that constraint alone, the same defense-in-depth
        // posture the constraint's own migration doc names.
        let rows: Vec<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at, kind, architecture_doc FROM organization \
             WHERE parent_id IS NULL AND repo_id IS NULL ORDER BY path",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_organization).collect()
    }

    async fn list_all_organizations(&self) -> Result<Vec<Organization>> {
        // NF-25: same `repo_id IS NULL` exclusion as `list_root_organizations`
        // -- a synthetic repo node must never appear in a "pick an org"
        // dropdown or an org-tree browser.
        let rows: Vec<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at, kind, architecture_doc FROM organization \
             WHERE repo_id IS NULL ORDER BY path",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_organization).collect()
    }

    async fn find_repo_node(&self, repo_id: RepoId) -> Result<Option<Organization>> {
        let row: Option<OrganizationRow> = sqlx::query_as(
            "SELECT id, parent_id, name, slug, path::text, created_at, kind, architecture_doc FROM organization WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row.map(row_to_organization).transpose()
    }

    async fn get_or_create_repo_node(&self, repo_id: RepoId, parent_org_id: OrgId) -> Result<Organization> {
        // Upsert-to-fetch-existing: `DO UPDATE SET repo_id = excluded's
        // own current value` is a no-op write, but (unlike `DO NOTHING`)
        // still lets `RETURNING` produce the already-existing row on a
        // repeat call -- atomic, so two concurrent "create the first
        // repo-scoped binding for this repo" requests can't race into two
        // nodes for the same repo (the partial unique index would refuse
        // the second `INSERT` outright without the `ON CONFLICT` clause).
        let slug = format!("repo_{}", repo_id.as_uuid().simple());
        let name = format!("repo:{}", repo_id.as_uuid());
        let row: OrganizationRow = sqlx::query_as(
            "INSERT INTO organization (id, parent_id, name, slug, repo_id) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (repo_id) WHERE repo_id IS NOT NULL DO UPDATE SET repo_id = organization.repo_id \
             RETURNING id, parent_id, name, slug, path::text, created_at, kind, architecture_doc",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(parent_org_id.as_uuid())
        .bind(&name)
        .bind(&slug)
        .bind(repo_id.as_uuid())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_organization(row)
    }

    async fn delete_repo_node_if_no_bindings_remain(&self, repo_id: RepoId) -> Result<()> {
        // Atomic check-and-delete -- no separate "list bindings, then
        // maybe delete" round trip to race against a concurrent create.
        // A no-op (0 rows) when bindings remain, or when no node exists
        // at all -- both are valid, ordinary states, not errors.
        sqlx::query(
            "DELETE FROM organization WHERE repo_id = $1 \
             AND NOT EXISTS (SELECT 1 FROM org_role_binding WHERE org_id = organization.id)",
        )
        .bind(repo_id.as_uuid())
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn delete_organization(&self, id: OrgId) -> Result<()> {
        // One query for existence + the synthetic-node check together --
        // `repo_id` is not on the public `Organization` struct (nothing
        // outside this check needs it), so it's read directly here rather
        // than via `get_organization`.
        let row: Option<(Option<uuid::Uuid>,)> =
            sqlx::query_as("SELECT repo_id FROM organization WHERE id = $1").bind(id.as_uuid()).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some((repo_id,)) = row else {
            return Err(Error::NotFound(format!("organization {id}")));
        };
        if let Some(repo_id) = repo_id {
            return Err(Error::Conflict(format!(
                "organization {id} is a synthetic per-repo node (repo_id {repo_id}) -- it is managed by the role-binding machinery, not deletable directly"
            )));
        }

        let (has_child,): (bool,) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM organization WHERE parent_id = $1)")
            .bind(id.as_uuid())
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if has_child {
            return Err(Error::Conflict(format!("organization {id} has at least one child organization -- delete its children first")));
        }

        let (has_repo,): (bool,) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM repository WHERE org_id = $1)")
            .bind(id.as_uuid())
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if has_repo {
            return Err(Error::Conflict(format!("organization {id} still has at least one repository directly under it -- move or delete them first")));
        }

        // User-reported (2026-09-10), real data loss confirmed on a live
        // deployment: a `system_repository` membership (Phase 9) lives on
        // a completely different repository than this one -- deliberately
        // *not* derived from the org tree (`ARCHITECTURE.md` §4.4a), so a
        // repository registered as this System's `SPEC` member can sit in
        // an entirely unrelated org and never trip the `has_repo` check
        // above. Without this check, deleting a `kind = SYSTEM` org that
        // still has members silently cascade-deletes (`0067`'s own
        // `spec_change.system_id ... ON DELETE CASCADE`, and everything
        // chained off it: deltas, tasks, `repository_change` execution
        // state, snapshots) the *entire* change/task history for every
        // change ever opened against it -- unrecoverable from git alone,
        // since adoption/claim/in-progress state has no git representation
        // to replay from. `spec_source.system_id` alone survives (`0065`'s
        // own `ON DELETE SET NULL`), leaving exactly the inconsistent
        // "scope=SYSTEM, system_id=null" state `spec_api.rs`'s own read
        // path already has to guard against reading — this check exists so
        // that state is never reached via deletion in the first place.
        let (has_system_repo,): (bool,) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM system_repository WHERE system_id = $1)")
            .bind(id.as_uuid())
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if has_system_repo {
            return Err(Error::Conflict(format!(
                "organization {id} is still registered as a System for at least one repository (system_repository) -- unregister them first (DELETE /orgs/{{id}}/system-repositories/{{repo_id}}), or their entire spec-change history (proposals, tasks, execution state) would be silently and unrecoverably deleted"
            )));
        }

        // Everything else references `organization` via `ON DELETE
        // CASCADE` (role bindings, branch protection defaults, task
        // reference patterns, ...) -- this is the one statement that
        // triggers all of it, same shape as `PostgresMetadataRepository::
        // delete_repository`'s own doc.
        sqlx::query("DELETE FROM organization WHERE id = $1").bind(id.as_uuid()).execute(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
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

    /// The "Project" idea's own real schema, updated for `kind`
    /// (Phase 9, D1): a fresh org defaults to `kind = Organization,
    /// architecture_doc = None`, both are settable independently of
    /// every other field (slug/parent unchanged), and a later call can
    /// clear `architecture_doc` back to `None` -- a System that never
    /// gets one written, or has one removed, is a real, valid state, not
    /// an error.
    #[tokio::test]
    async fn update_project_fields_round_trips_and_defaults_correctly() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let id = OrgId::generate();
        let created = repo.create_organization(id, None, "Platform", unique_slug("platform")).await.unwrap();
        assert_eq!(created.kind, OrgKind::Organization, "a fresh org must not default to being a System");
        assert_eq!(created.architecture_doc, None);

        let updated = repo.update_project_fields(id, OrgKind::System, Some("# Architecture\n\nreal docs")).await.unwrap();
        assert_eq!(updated.kind, OrgKind::System);
        assert_eq!(updated.architecture_doc.as_deref(), Some("# Architecture\n\nreal docs"));
        assert_eq!(updated.slug, created.slug, "unrelated fields must be untouched");
        assert_eq!(updated.path, created.path);

        let fetched = repo.get_organization(id).await.unwrap();
        assert_eq!(fetched, updated);

        let cleared = repo.update_project_fields(id, OrgKind::System, None).await.unwrap();
        assert_eq!(cleared.architecture_doc, None, "a later call must be able to clear the doc back to None");
        assert_eq!(cleared.kind, OrgKind::System, "clearing the doc must not silently flip kind back to Organization");
    }

    /// The literal text of `0063-organization-kind.sql`, brought in at
    /// compile time so a moved/renamed migration file is a build failure
    /// for this test, not a silent skip (`IMPLEMENTATION_PRINCIPLES.md`
    /// §4b).
    const MIGRATION_0063: &str = include_str!("../../../db/changelogs/0063-organization-kind.sql");

    /// Phase 9, task 9a-0 (`tasks/phase-9-context.md` decision D1) -- the
    /// DoD's own test, "an org that was `is_project` comes back as
    /// `SYSTEM`."
    ///
    /// This runs `0063`'s **actual file contents** (`MIGRATION_0063`,
    /// via `test_support::extract_changeset`), not a hand-retyped copy of
    /// its `UPDATE` -- the defect §4b was written for: a retyped copy
    /// verifies itself, not the migration, and stays green through an
    /// edited/inverted/dropped statement in the real file. The extracted
    /// statements run **verbatim** (all three: the `ADD COLUMN`, the
    /// backfill `UPDATE`, and the `DROP COLUMN`) against an isolated
    /// scratch schema, so an unqualified `ALTER TABLE organization`/
    /// `UPDATE organization` in the file resolves to a throwaway table
    /// via `search_path`, never the real one -- `organization.is_project`
    /// is gone from the real schema by the time this test runs (dropped
    /// in this same migration), so there is no real table left to run
    /// the file against directly the way the `nf11` backfill test (kept
    /// against the real tables, `crate::lib::tests`) still can.
    ///
    /// **Acknowledged gap (§4b's third bullet):** the scratch table's
    /// pre-migration shape below is hand-written from reading
    /// `0007-organization.sql` and `0044-organization-project-fields.sql`,
    /// not itself derived from a file at test time -- it can drift from
    /// the real pre-0063 shape without this test noticing. What *is*
    /// covered end-to-end is the thing that actually broke before: the
    /// migration's own statements, executed unedited.
    #[tokio::test]
    async fn the_9a0_backfill_turns_every_is_project_row_into_system_and_leaves_the_rest_alone() {
        let pool = test_support::ephemeral_db_pool().await;
        // A single held connection: `search_path` is session-scoped, so
        // every statement below -- schema creation, the scratch table,
        // and the migration's own statements -- must run on the same
        // connection or the `SET search_path` wouldn't apply to them.
        let mut conn = pool.acquire().await.unwrap();

        // Uniquely named so two runs of this test's own binary -- or a
        // concurrently running one -- never race a `CREATE`/`DROP SCHEMA`
        // of the same name against each other; `ephemeral_db_pool` is one
        // real database shared by every test in this binary (see its own
        // doc), and tests run concurrently by default.
        let schema = format!("mig_9a0_{}", uuid::Uuid::new_v4().simple());

        // sqlx 0.9's SQL-injection guard rail requires `AssertSqlSafe` to
        // opt a dynamic string back in -- fine here, `schema` is built
        // from a fresh UUID, never from any external input (same use
        // this crate's own `test-support::ephemeral_db_pool` already
        // makes).
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}"))).execute(&mut *conn).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("SET search_path TO {schema}"))).execute(&mut *conn).await.unwrap();

        // `organization`'s pre-0063 shape: what `0007-organization.sql`
        // plus `0044-organization-project-fields.sql` produced -- `kind`
        // does not exist yet, it's this migration's own `ADD COLUMN`.
        sqlx::query(
            "CREATE TABLE organization (\
                 id UUID PRIMARY KEY, \
                 name TEXT NOT NULL, \
                 slug TEXT NOT NULL, \
                 path TEXT NOT NULL, \
                 is_project BOOLEAN NOT NULL DEFAULT false, \
                 architecture_doc TEXT\
             )",
        )
        .execute(&mut *conn)
        .await
        .unwrap();

        let was_project = uuid::Uuid::new_v4();
        let was_not = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO organization (id, name, slug, path, is_project) VALUES \
             ($1, 'Was Project', 'was-project', 'was-project', true), \
             ($2, 'Was Not', 'was-not', 'was-not', false)",
        )
        .bind(was_project)
        .bind(was_not)
        .execute(&mut *conn)
        .await
        .unwrap();

        // The migration file's own statements -- read from disk (via
        // `include_str!` above), not retyped -- run exactly as written.
        let backfill = test_support::extract_changeset(MIGRATION_0063, "ai-author:0063-organization-kind");
        sqlx::raw_sql(sqlx::AssertSqlSafe(backfill)).execute(&mut *conn).await.unwrap();

        let (kind_project,): (String,) =
            sqlx::query_as("SELECT kind FROM organization WHERE id = $1").bind(was_project).fetch_one(&mut *conn).await.unwrap();
        assert_eq!(kind_project, "SYSTEM", "an org that was is_project = true must come back as SYSTEM");

        let (kind_not,): (String,) =
            sqlx::query_as("SELECT kind FROM organization WHERE id = $1").bind(was_not).fetch_one(&mut *conn).await.unwrap();
        assert_eq!(kind_not, "ORGANIZATION", "an org that was never is_project must stay ORGANIZATION, not be swept into SYSTEM too");

        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE"))).execute(&mut *conn).await.unwrap();
    }

    #[tokio::test]
    async fn update_project_fields_on_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let err = repo.update_project_fields(OrgId::generate(), OrgKind::System, None).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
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

    /// NF-25's tests share one repository row per test, created directly
    /// via `MetadataRepository` (the same crate, no cross-crate fixture
    /// needed) -- a real row, since `organization.repo_id` is a real FK.
    async fn create_test_repository(pool: sqlx::PgPool, org_id: uuid::Uuid) -> RepoId {
        let repo = crate::PostgresMetadataRepository::new(pool);
        let id = RepoId::generate();
        let path = common::RepoPath::new(format!("nf25-{}", uuid::Uuid::new_v4().simple())).unwrap();
        crate::MetadataRepository::create_repository(&repo, id, path, Some(org_id), "/data/repos/nf25-test.git")
            .await
            .unwrap();
        id
    }

    /// NF-25: idempotent, and never surfaces in the two "enumerate every
    /// org" listings -- the whole point of `repo_id IS NOT NULL` marking a
    /// node synthetic rather than adding a second, redundant "kind" column.
    #[tokio::test]
    async fn get_or_create_repo_node_is_idempotent_and_invisible_to_org_listings() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());

        let acme = OrgId::generate();
        let acme_org = orgs.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let repo_id = create_test_repository(pool, acme.as_uuid()).await;

        let first = orgs.get_or_create_repo_node(repo_id, acme).await.unwrap();
        assert_eq!(first.parent_id, Some(acme));
        assert_eq!(first.path, format!("{}.repo_{}", acme_org.path, repo_id.as_uuid().simple()));

        let second = orgs.get_or_create_repo_node(repo_id, acme).await.unwrap();
        assert_eq!(second.id, first.id, "a second call must return the same node, not create a duplicate");
        assert_eq!(second.path, first.path);

        let found = orgs.find_repo_node(repo_id).await.unwrap();
        assert_eq!(found, Some(first.clone()));

        let roots: Vec<OrgId> = orgs.list_root_organizations().await.unwrap().iter().map(|o| o.id).collect();
        assert!(!roots.contains(&first.id), "a synthetic repo node must never appear as a root org");
        let all: Vec<OrgId> = orgs.list_all_organizations().await.unwrap().iter().map(|o| o.id).collect();
        assert!(!all.contains(&first.id), "a synthetic repo node must never appear in the flat org listing either");
    }

    /// NF-25: the check-and-delete stays a no-op while a real binding
    /// still references the node, and only removes it once the last one
    /// is gone -- proven against `RoleBindingRepository` for real, not
    /// simulated by inserting/deleting rows this module doesn't own.
    #[tokio::test]
    async fn delete_repo_node_if_no_bindings_remain_only_deletes_once_truly_empty() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = crate::role_binding::PostgresRoleBindingRepository::new(pool.clone());

        let acme = OrgId::generate();
        orgs.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let repo_id = create_test_repository(pool, acme.as_uuid()).await;
        let node = orgs.get_or_create_repo_node(repo_id, acme).await.unwrap();

        use crate::role_binding::{Effect, Role, RoleBindingRepository};
        let binding_id = uuid::Uuid::new_v4();
        bindings.create_binding(binding_id, node.id, "alice", Role::Reader, Effect::Allow).await.unwrap();

        orgs.delete_repo_node_if_no_bindings_remain(repo_id).await.unwrap();
        assert!(orgs.find_repo_node(repo_id).await.unwrap().is_some(), "must not delete the node while a binding still references it");

        bindings.delete_binding(binding_id).await.unwrap();
        orgs.delete_repo_node_if_no_bindings_remain(repo_id).await.unwrap();
        assert!(orgs.find_repo_node(repo_id).await.unwrap().is_none(), "must delete the node once its last binding is gone");
    }

    /// **NF-25's own decisive test, verbatim from its DoD**: "move an org
    /// that has repo-level bindings under it and assert the repo nodes
    /// survive `organization_cascade_path`'s depth-rewrite trigger
    /// correctly." This is the scenario that could actually have killed
    /// the "synthetic deepest ltree label" design -- if a repo node were
    /// anything other than an ordinary child row, moving its parent would
    /// leave its `path` stale, silently breaking every repo-scoped binding
    /// under it (`org_scope_match` would stop matching the request's *new*
    /// resolved path). It isn't: `organization_cascade_path` (0007) already
    /// rewrites every row with `path <@ OLD.path`, and a repo node is just
    /// such a row.
    #[tokio::test]
    async fn moving_the_parent_org_rewrites_a_repo_nodes_path_too() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());

        let acme = OrgId::generate();
        let acme_slug = unique_slug("acme");
        orgs.create_organization(acme, None, "Acme", acme_slug.clone()).await.unwrap();
        let repo_id = create_test_repository(pool, acme.as_uuid()).await;
        let node_before = orgs.get_or_create_repo_node(repo_id, acme).await.unwrap();

        let widgets = OrgId::generate();
        let widgets_org = orgs.create_organization(widgets, None, "Widgets", unique_slug("widgets")).await.unwrap();

        // Move the repo's *own* org (not the node itself) under an
        // unrelated new parent -- the repo node was never touched
        // directly, only its ancestor.
        orgs.move_organization(acme, Some(widgets)).await.unwrap();

        let node_after = orgs.find_repo_node(repo_id).await.unwrap().unwrap();
        assert_eq!(node_after.id, node_before.id, "the same node, not a new one");
        assert_eq!(
            node_after.path,
            format!("{}.{}.repo_{}", widgets_org.path, acme_slug.as_str(), repo_id.as_uuid().simple()),
            "the repo node's path must reflect acme's new ancestor, exactly like any other descendant"
        );
        assert_ne!(node_after.path, node_before.path, "the path must actually have changed, not just still parse");
    }

    /// Backlog item 5: `set_name` changes `name` in place and leaves
    /// `slug`/`path` untouched -- the two fields are genuinely
    /// independent now, unlike the old UI, which conflated "rename" with
    /// "change the slug."
    #[tokio::test]
    async fn set_name_changes_the_display_name_and_leaves_slug_and_path_alone() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let id = OrgId::generate();
        let created = repo.create_organization(id, None, "Old Name", unique_slug("stable")).await.unwrap();

        let renamed = repo.set_name(id, "New Name").await.unwrap();
        assert_eq!(renamed.name, "New Name");
        assert_eq!(renamed.slug, created.slug, "set_name must not touch the slug");
        assert_eq!(renamed.path, created.path, "set_name must not touch the path");

        let fetched = repo.get_organization(id).await.unwrap();
        assert_eq!(fetched, renamed);
    }

    #[tokio::test]
    async fn set_name_on_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let err = repo.set_name(OrgId::generate(), "Whatever").await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    /// Backlog item 5's own 500 defect, at the layer that actually
    /// produces the error: a rename that collides with a sibling's slug
    /// must come back as `Error::Conflict`, not the bare `Error::Other`
    /// that `apps/server::orgs::error_response` maps to a `500`.
    #[tokio::test]
    async fn renaming_to_a_slug_a_sibling_already_owns_is_a_conflict_not_other() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let parent_id = OrgId::generate();
        repo.create_organization(parent_id, None, "Parent", unique_slug("parent")).await.unwrap();
        let taken_slug = unique_slug("taken");
        repo.create_organization(OrgId::generate(), Some(parent_id), "First", taken_slug.clone()).await.unwrap();
        let second_id = OrgId::generate();
        repo.create_organization(second_id, Some(parent_id), "Second", unique_slug("second")).await.unwrap();

        let err = repo.rename_organization(second_id, taken_slug).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "expected a real Conflict, got {err:?}");
    }

    /// Root siblings hit the other partial unique index
    /// (`organization_root_slug_key`) -- proven separately from the
    /// sub-org case above since it's a genuinely different constraint.
    #[tokio::test]
    async fn renaming_a_root_org_to_a_slug_another_root_owns_is_a_conflict() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let taken_slug = unique_slug("root_taken");
        repo.create_organization(OrgId::generate(), None, "First Root", taken_slug.clone()).await.unwrap();
        let second_id = OrgId::generate();
        repo.create_organization(second_id, None, "Second Root", unique_slug("root_second")).await.unwrap();

        let err = repo.rename_organization(second_id, taken_slug).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "expected a real Conflict, got {err:?}");
    }

    /// Backlog item 3's own DoD: an empty org (no children, no
    /// repositories) deletes cleanly.
    #[tokio::test]
    async fn delete_organization_succeeds_on_an_empty_org() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let id = OrgId::generate();
        repo.create_organization(id, None, "Doomed", unique_slug("doomed")).await.unwrap();

        repo.delete_organization(id).await.unwrap();
        let err = repo.get_organization(id).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "the org must really be gone");
    }

    #[tokio::test]
    async fn delete_organization_on_an_unknown_id_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let err = repo.delete_organization(OrgId::generate()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    /// Backlog item 3: a parent with a live child is refused, not
    /// cascaded -- deleting the child first, then the parent, must
    /// actually succeed afterward (proving the refusal really is just
    /// "children first," not a permanent lock).
    #[tokio::test]
    async fn delete_organization_refuses_a_parent_with_a_child_until_the_child_is_gone() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresOrganizationRepository::new(pool);

        let parent = OrgId::generate();
        repo.create_organization(parent, None, "Parent", unique_slug("parent")).await.unwrap();
        let child = OrgId::generate();
        repo.create_organization(child, Some(parent), "Child", unique_slug("child")).await.unwrap();

        let err = repo.delete_organization(parent).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "expected a Conflict naming the child, got {err:?}");
        if let Error::Conflict(msg) = &err {
            assert!(msg.contains("child organization"), "message should say why: {msg:?}");
        }

        // The parent must still be there -- a refused delete is not a
        // partial one.
        repo.get_organization(parent).await.unwrap();

        repo.delete_organization(child).await.unwrap();
        repo.delete_organization(parent).await.unwrap();
        let err = repo.get_organization(parent).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "the parent must really be gone once its child is");
    }

    /// Backlog item 3: an org still holding a repository is refused too
    /// -- repositories must never be orphaned by an org delete.
    #[tokio::test]
    async fn delete_organization_refuses_an_org_that_still_holds_a_repository() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());

        let id = OrgId::generate();
        orgs.create_organization(id, None, "Has A Repo", unique_slug("hasrepo")).await.unwrap();
        create_test_repository(pool, id.as_uuid()).await;

        let err = orgs.delete_organization(id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "expected a Conflict naming the repository, got {err:?}");
        if let Error::Conflict(msg) = &err {
            assert!(msg.contains("repository"), "message should say why: {msg:?}");
        }
        orgs.get_organization(id).await.unwrap();
    }

    /// User-reported (2026-09-10), real data loss confirmed on a live
    /// deployment: `system_repository` (Phase 9) is deliberately *not*
    /// derived from the org tree (`ARCHITECTURE.md` §4.4a), so a
    /// repository registered as a System's `SPEC` member can live in a
    /// completely different org and never trip the "still holds a
    /// repository" check above. Without this guard, deleting that System
    /// org silently cascade-deletes (`spec_change.system_id ... ON DELETE
    /// CASCADE`, Phase 9's own `0067`) the entire change/task history for
    /// every change ever opened against it -- unrecoverable from git
    /// alone, since adoption/claim/execution state has no git
    /// representation to replay from.
    #[tokio::test]
    async fn delete_organization_refuses_a_system_still_registered_to_a_repository_elsewhere() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let system_repos = crate::PostgresSystemRepositoryRepository::new(pool.clone());

        // The repository lives under a *different* org entirely -- the
        // exact shape that let this slip past the existing `has_repo`
        // check, which only ever looks at `repository.org_id`.
        let unrelated_org = OrgId::generate();
        orgs.create_organization(unrelated_org, None, "Unrelated Org", unique_slug("unrelated")).await.unwrap();
        let repo_id = create_test_repository(pool.clone(), unrelated_org.as_uuid()).await;

        let system_id = OrgId::generate();
        orgs.create_organization(system_id, None, "A Real System", unique_slug("realsystem")).await.unwrap();
        orgs.update_project_fields(system_id, OrgKind::System, None).await.unwrap();
        crate::SystemRepositoryRepository::add(&system_repos, system_id, repo_id, crate::SystemRepositoryRole::Spec).await.unwrap();

        let err = orgs.delete_organization(system_id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "expected a Conflict naming the System membership, got {err:?}");
        if let Error::Conflict(msg) = &err {
            assert!(msg.contains("system_repository") || msg.contains("System"), "message should say why: {msg:?}");
        }
        orgs.get_organization(system_id).await.unwrap();

        // Unregistering first must make the delete succeed -- the guard
        // must not over-block a genuinely empty System.
        crate::SystemRepositoryRepository::remove(&system_repos, system_id, repo_id).await.unwrap();
        orgs.delete_organization(system_id).await.unwrap();
    }

    /// Backlog item 3: a synthetic per-repo node is not deletable through
    /// this method at all, even though it has neither children nor a
    /// repository "directly under it" in the `org_id` sense -- it *is*
    /// the repo's own node.
    #[tokio::test]
    async fn delete_organization_refuses_a_synthetic_repo_node() {
        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());

        let acme = OrgId::generate();
        orgs.create_organization(acme, None, "Acme", unique_slug("acme")).await.unwrap();
        let repo_id = create_test_repository(pool, acme.as_uuid()).await;
        let node = orgs.get_or_create_repo_node(repo_id, acme).await.unwrap();

        let err = orgs.delete_organization(node.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "expected a Conflict naming the synthetic node, got {err:?}");
        if let Error::Conflict(msg) = &err {
            assert!(msg.contains("synthetic"), "message should say why: {msg:?}");
        }
    }
}
