//! `BRANCH_PROTECTION` (P1-7, `P1-T7`, `ARCHITECTURE.md` §4.4a — "repository/
//! branch policy answers 'what can they do to this ref'"). A rule matches a
//! branch name within one repository and can block direct pushes and/or
//! non-fast-forward pushes (force-push, deletion) to any ref that matches
//! it. Enforcement (the actual rejection matrix, and the `admin`-holder
//! override) lives in `apps/server::branch_protection::evaluate_ref_updates`
//! (NF-14 — shared between the `pre-receive` hook and any future REST
//! ref-mutator) — this crate only owns the rules and the pattern matcher,
//! the same split `role_binding.rs` uses for policy rows versus enforcement.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, OrgId, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

/// One stored `branch_protection` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchProtection {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub pattern: String,
    pub block_direct_push: bool,
    pub block_force_push: bool,
    /// The "configured minimum" P2-5's own DoD names — 0 means no
    /// approval requirement at all (every existing rule's behavior
    /// before this column existed). Counting/comparing against this is
    /// P2-5's job (`crates/metadata::mr_review`); actually refusing to
    /// merge below it is P2-9's Merge Gate, not enforced here or in
    /// `pre-receive` (a raw push has no associated MR to count reviews
    /// against in the first place).
    pub required_approvals: i32,
    /// NF-41 (§5.3's own gate note: "ship the conservative schema now").
    /// `required_approvals`'s own sibling and identical precedent — a
    /// configured minimum, 0 by default (every rule created before this
    /// column existed, and every rule created after it until an operator
    /// deliberately raises it). **Inert**: nothing reads this field yet
    /// — `mr_review::required_approvals_satisfied` counts every approval
    /// regardless of `author_kind`, and the Merge Gate (`apps/server::merge_gate`)
    /// only ever consults `required_approvals`. Teaching both to also
    /// respect this column is real, separate future work, gated on the
    /// same product-owner policy answer this whole task's own DoD names
    /// — recorded now so that day needs no migration first.
    pub required_human_approvals: i32,
    /// Named check contexts that must pass before an MR can merge. An empty
    /// list preserves the legacy policy of aggregating every reported check.
    pub required_check_contexts: Vec<String>,
    /// GitHub/Bitbucket-style "restrict who can push" — subjects allowed
    /// to bypass `block_direct_push`/`block_force_push` without needing
    /// full repo `admin`. Same grammar `org_role_binding.subject` already
    /// established: either a bare identity subject, or `team:
    /// <keycloak_group_id>` (NF-26, resolved live against Keycloak at
    /// enforcement time — see `apps/server::branch_protection::
    /// is_pusher_allowed`). Empty (the default) means no restriction
    /// beyond the two boolean flags — unchanged behavior for every rule
    /// created before this field existed.
    pub allowed_pushers: Vec<String>,
    pub created_at: DateTime<Utc>,
}

impl BranchProtection {
    /// Whether `branch_name` (no `refs/heads/` prefix) matches this rule.
    ///
    /// Deliberately **not** a full glob — exact match, or a single trailing
    /// `*` as a prefix match (`release/*`). A real glob crate would need to
    /// handle character classes, multi-segment `**`, escaping, none of
    /// which any real branch-naming convention needs; the two shapes here
    /// cover "protect this one branch" and "protect this whole family",
    /// which is what every branch-protection UI anyone has ever used
    /// actually offers.
    pub fn matches(&self, branch_name: &str) -> bool {
        match self.pattern.strip_suffix('*') {
            Some(prefix) => branch_name.starts_with(prefix),
            None => branch_name == self.pattern,
        }
    }
}

/// Finds the applicable rule (if any) for a `pre-receive` ref-update line's
/// ref name. Non-branch refs (tags, notes, anything not under
/// `refs/heads/`) never match — branch protection is, definitionally, about
/// branches. When more than one rule matches the same branch, the longest
/// pattern wins — a plain heuristic for "more specific wins" that's
/// sufficient here since overlapping patterns on one branch are an edge
/// case no real deployment is expected to lean on.
pub fn matching_rule<'a>(rules: &'a [BranchProtection], ref_name: &str) -> Option<&'a BranchProtection> {
    let branch_name = ref_name.strip_prefix("refs/heads/")?;
    rules.iter().filter(|r| r.matches(branch_name)).max_by_key(|r| r.pattern.len())
}

/// An org-level default (backlog item, `tasks/impr_and_errors.md`'s own
/// "Наброски" list item 6 — moderation settings "на нескольких уровнях, с
/// возможностью наследования или переопределения"). Same shape as
/// [`BranchProtection`], `org_id` instead of `repo_id` — a repository
/// under this org's own subtree inherits it unless the repository
/// declares its own rule for the identical `pattern` (see
/// [`PostgresBranchProtectionRepository::list_effective_rules`]'s own doc
/// for the exact resolution).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgBranchProtectionDefault {
    pub id: Uuid,
    pub org_id: OrgId,
    pub pattern: String,
    pub block_direct_push: bool,
    pub block_force_push: bool,
    pub required_approvals: i32,
    pub required_human_approvals: i32,
    pub required_check_contexts: Vec<String>,
    pub allowed_pushers: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait BranchProtectionRepository: Send + Sync {
    /// `id` is caller-generated, same reasoning as `RoleBindingRepository`:
    /// the caller may need to reference the row before Postgres answers.
    #[allow(clippy::too_many_arguments)]
    async fn create_rule(
        &self,
        id: Uuid,
        repo_id: RepoId,
        pattern: &str,
        block_direct_push: bool,
        block_force_push: bool,
        required_approvals: i32,
        required_human_approvals: i32,
        required_check_contexts: &[String],
        allowed_pushers: &[String],
    ) -> Result<BranchProtection>;

    /// Scoped to `repo_id` as well as `id` — the same reason
    /// `role_bindings::delete_binding`'s handler re-checks an org before
    /// deleting: without it, an admin of any repo could delete a rule in
    /// any other repo just by guessing its id. `NotFound` if the rule
    /// isn't there (under that `repo_id`) — a silent success would let a
    /// removal appear to have happened when it didn't.
    async fn delete_rule(&self, repo_id: RepoId, id: Uuid) -> Result<()>;

    async fn list_rules(&self, repo_id: RepoId) -> Result<Vec<BranchProtection>>;

    /// `id` is caller-generated, same reasoning as [`create_rule`](Self::create_rule).
    #[allow(clippy::too_many_arguments)]
    async fn create_org_default(
        &self,
        id: Uuid,
        org_id: OrgId,
        pattern: &str,
        block_direct_push: bool,
        block_force_push: bool,
        required_approvals: i32,
        required_human_approvals: i32,
        required_check_contexts: &[String],
        allowed_pushers: &[String],
    ) -> Result<OrgBranchProtectionDefault>;

    /// Scoped to `org_id` as well as `id`, same reasoning as
    /// [`delete_rule`](Self::delete_rule) being scoped to `repo_id`.
    async fn delete_org_default(&self, org_id: OrgId, id: Uuid) -> Result<()>;

    /// Defaults attached to exactly this org node (not inherited from an
    /// ancestor, not resolved against any repository) — the admin-facing
    /// "what has *this* node itself declared" listing.
    async fn list_org_defaults(&self, org_id: OrgId) -> Result<Vec<OrgBranchProtectionDefault>>;

    /// The **effective** rule set for `repo_id`: every real repo-level
    /// rule, plus every org-level default inherited from the repo's own
    /// org ancestor chain (nearest ancestor wins when more than one level
    /// declares the same `pattern`), **excluding** any org default whose
    /// `pattern` exactly matches a repo-level rule's own pattern — an
    /// explicit repo-level rule always overrides an inherited default for
    /// that same pattern, never merges with it. Feed the result straight
    /// into [`matching_rule`] exactly as a plain [`list_rules`](Self::list_rules)
    /// result already is — "most specific pattern wins" composes
    /// correctly across the repo/org boundary for free, since it has no
    /// concept of where a rule came from, only how specific its pattern
    /// is.
    ///
    /// Returned org-inherited rows carry `repo_id` set to `repo_id`
    /// (there is no other value that would make sense for feeding into
    /// [`matching_rule`]) — callers that need to show a human *where* a
    /// rule actually came from should use [`list_inherited_defaults`](Self::list_inherited_defaults)
    /// instead, not try to recover that from this method's own output.
    ///
    /// **A real, named v1 scope limit**: the `pre-receive` hook's own
    /// offline fail-closed guarantee (`storage::BRANCH_PROTECTION_MARKER_FILE`,
    /// see `crates/git::git_binary`'s own doc) is maintained only for
    /// repo-level rules, written by `apps/server::branch_protection`'s
    /// create/delete handlers. An org-level default has no equivalent
    /// per-repository marker — walking every repository under an org's
    /// subtree on every default change (and every future repo created
    /// under it afterward) is real, separate infrastructure this pass
    /// doesn't build. A repository with *only* an inherited org default
    /// (no rule of its own) fails **open**, not closed, if the branch-protection
    /// HTTP check becomes unreachable — the same posture an entirely
    /// unprotected repository already has today, not a regression, but a
    /// real limit worth stating plainly rather than silently.
    async fn list_effective_rules(&self, repo_id: RepoId) -> Result<Vec<BranchProtection>>;

    /// The human/agent-facing counterpart to [`list_effective_rules`](Self::list_effective_rules):
    /// every org default this repository would inherit, **with the org
    /// path it came from and whether a repo-level rule shadows it**
    /// — the two facts [`list_effective_rules`](Self::list_effective_rules)'s
    /// own `BranchProtection`-shaped output cannot carry. One entry per
    /// distinct `pattern` (nearest ancestor wins, same resolution), newest
    /// -- nearest -- first.
    async fn list_inherited_defaults(&self, repo_id: RepoId) -> Result<Vec<InheritedBranchProtectionDefault>>;
}

/// One row of [`BranchProtectionRepository::list_inherited_defaults`]'s
/// own output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InheritedBranchProtectionDefault {
    pub default: OrgBranchProtectionDefault,
    /// The declaring org node's own `ltree` path, e.g. `acme.platform`.
    pub org_path: String,
    /// `true` when this repository also has its own rule for the
    /// identical `pattern` — [`list_effective_rules`](BranchProtectionRepository::list_effective_rules)
    /// uses that repo-level rule instead, not this one; still listed here
    /// (not silently dropped) so a viewer can see the override actually
    /// happened, not just infer its absence.
    pub shadowed_by_repo_rule: bool,
}

pub struct PostgresBranchProtectionRepository {
    pool: PgPool,
}

impl PostgresBranchProtectionRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// sqlx 0.9 requires query strings to be `&'static str`, so column lists are
// spelled out per query rather than composed — same note as
// `role_binding.rs`/`organization.rs`.

type Row = (Uuid, Uuid, String, bool, bool, DateTime<Utc>, i32, i32, Vec<String>, Vec<String>);

fn row_to_rule(row: Row) -> BranchProtection {
    BranchProtection {
        id: row.0,
        repo_id: RepoId::new(row.1),
        pattern: row.2,
        block_direct_push: row.3,
        block_force_push: row.4,
        created_at: row.5,
        required_approvals: row.6,
        required_human_approvals: row.7,
        required_check_contexts: row.8,
        allowed_pushers: row.9,
    }
}

type OrgDefaultRow = (Uuid, Uuid, String, bool, bool, DateTime<Utc>, i32, i32, Vec<String>, Vec<String>);

fn row_to_org_default(row: OrgDefaultRow) -> OrgBranchProtectionDefault {
    OrgBranchProtectionDefault {
        id: row.0,
        org_id: OrgId::new(row.1),
        pattern: row.2,
        block_direct_push: row.3,
        block_force_push: row.4,
        created_at: row.5,
        required_approvals: row.6,
        required_human_approvals: row.7,
        required_check_contexts: row.8,
        allowed_pushers: row.9,
    }
}

#[async_trait]
impl BranchProtectionRepository for PostgresBranchProtectionRepository {
    async fn create_rule(
        &self,
        id: Uuid,
        repo_id: RepoId,
        pattern: &str,
        block_direct_push: bool,
        block_force_push: bool,
        required_approvals: i32,
        required_human_approvals: i32,
        required_check_contexts: &[String],
        allowed_pushers: &[String],
    ) -> Result<BranchProtection> {
        let row: Row = sqlx::query_as(
            "INSERT INTO branch_protection (id, repo_id, pattern, block_direct_push, block_force_push, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             RETURNING id, repo_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(pattern)
        .bind(block_direct_push)
        .bind(block_force_push)
        .bind(required_approvals)
        .bind(required_human_approvals)
        .bind(required_check_contexts)
        .bind(allowed_pushers)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        Ok(row_to_rule(row))
    }

    async fn delete_rule(&self, repo_id: RepoId, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM branch_protection WHERE repo_id = $1 AND id = $2")
            .bind(repo_id.as_uuid())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("branch protection rule {id}")));
        }
        Ok(())
    }

    async fn list_rules(&self, repo_id: RepoId) -> Result<Vec<BranchProtection>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, repo_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers \
             FROM branch_protection WHERE repo_id = $1 ORDER BY pattern",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        Ok(rows.into_iter().map(row_to_rule).collect())
    }

    async fn create_org_default(
        &self,
        id: Uuid,
        org_id: OrgId,
        pattern: &str,
        block_direct_push: bool,
        block_force_push: bool,
        required_approvals: i32,
        required_human_approvals: i32,
        required_check_contexts: &[String],
        allowed_pushers: &[String],
    ) -> Result<OrgBranchProtectionDefault> {
        let row: OrgDefaultRow = sqlx::query_as(
            "INSERT INTO org_branch_protection_default (id, org_id, pattern, block_direct_push, block_force_push, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             RETURNING id, org_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers",
        )
        .bind(id)
        .bind(org_id.as_uuid())
        .bind(pattern)
        .bind(block_direct_push)
        .bind(block_force_push)
        .bind(required_approvals)
        .bind(required_human_approvals)
        .bind(required_check_contexts)
        .bind(allowed_pushers)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        Ok(row_to_org_default(row))
    }

    async fn delete_org_default(&self, org_id: OrgId, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM org_branch_protection_default WHERE org_id = $1 AND id = $2")
            .bind(org_id.as_uuid())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("org branch protection default {id}")));
        }
        Ok(())
    }

    async fn list_org_defaults(&self, org_id: OrgId) -> Result<Vec<OrgBranchProtectionDefault>> {
        let rows: Vec<OrgDefaultRow> = sqlx::query_as(
            "SELECT id, org_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers \
             FROM org_branch_protection_default WHERE org_id = $1 ORDER BY pattern",
        )
        .bind(org_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        Ok(rows.into_iter().map(row_to_org_default).collect())
    }

    async fn list_effective_rules(&self, repo_id: RepoId) -> Result<Vec<BranchProtection>> {
        let own_rules = self.list_rules(repo_id).await?;

        // Nearest-ancestor-wins, mirroring `MetadataRepository::
        // list_permissions`'s own `ORDER BY nlevel(o.path) DESC` idiom for
        // `org_role_binding` inheritance (§4.4a) -- same shape, different
        // table. A repository with no `org_id` (or whose org has no
        // ancestor with any default) simply yields zero rows here, not an
        // error, matching that precedent's own "org-less repo, empty list"
        // contract.
        let inherited_rows: Vec<OrgDefaultRow> = sqlx::query_as(
            "SELECT d.id, d.org_id, d.pattern, d.block_direct_push, d.block_force_push, d.created_at, \
                    d.required_approvals, d.required_human_approvals, d.required_check_contexts, d.allowed_pushers \
             FROM repository r \
             JOIN organization ro ON ro.id = r.org_id \
             JOIN organization o ON o.path @> ro.path \
             JOIN org_branch_protection_default d ON d.org_id = o.id \
             WHERE r.id = $1 \
             ORDER BY nlevel(o.path) DESC, d.pattern",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        let own_patterns: std::collections::HashSet<String> = own_rules.iter().map(|r| r.pattern.clone()).collect();
        let mut seen_inherited_patterns = std::collections::HashSet::new();
        let mut effective = own_rules;
        for row in inherited_rows {
            let d = row_to_org_default(row);
            // An exact repo-level rule for this pattern always wins outright
            // -- never merged with the inherited default, matching this
            // method's own doc. `seen_inherited_patterns` keeps only the
            // nearest ancestor's own default when more than one level
            // declares the identical pattern (rows already arrive
            // nearest-first).
            if own_patterns.contains(d.pattern.as_str()) || !seen_inherited_patterns.insert(d.pattern.clone()) {
                continue;
            }
            effective.push(BranchProtection {
                id: d.id,
                repo_id,
                pattern: d.pattern,
                block_direct_push: d.block_direct_push,
                block_force_push: d.block_force_push,
                created_at: d.created_at,
                required_approvals: d.required_approvals,
                required_human_approvals: d.required_human_approvals,
                required_check_contexts: d.required_check_contexts,
                allowed_pushers: d.allowed_pushers,
            });
        }
        Ok(effective)
    }

    async fn list_inherited_defaults(&self, repo_id: RepoId) -> Result<Vec<InheritedBranchProtectionDefault>> {
        let own_rules = self.list_rules(repo_id).await?;
        let own_patterns: std::collections::HashSet<String> = own_rules.iter().map(|r| r.pattern.clone()).collect();

        type RowWithOrgPath = (Uuid, Uuid, String, bool, bool, DateTime<Utc>, i32, i32, Vec<String>, Vec<String>, String);
        let rows: Vec<RowWithOrgPath> = sqlx::query_as(
            "SELECT d.id, d.org_id, d.pattern, d.block_direct_push, d.block_force_push, d.created_at, \
                    d.required_approvals, d.required_human_approvals, d.required_check_contexts, d.allowed_pushers, o.path::text \
             FROM repository r \
             JOIN organization ro ON ro.id = r.org_id \
             JOIN organization o ON o.path @> ro.path \
             JOIN org_branch_protection_default d ON d.org_id = o.id \
             WHERE r.id = $1 \
             ORDER BY nlevel(o.path) DESC, d.pattern",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        let mut seen_patterns = std::collections::HashSet::new();
        let mut inherited = Vec::new();
        for (id, org_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers, org_path) in rows {
            let default = row_to_org_default((id, org_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, required_check_contexts, allowed_pushers));
            // Nearest ancestor wins here too, same as `list_effective_rules`
            // -- a more distant ancestor's own default for a pattern a
            // closer org already declares is not itself "inherited" by
            // this repository, it's shadowed one level before this repo
            // even enters the picture.
            if !seen_patterns.insert(default.pattern.clone()) {
                continue;
            }
            let shadowed_by_repo_rule = own_patterns.contains(&default.pattern);
            inherited.push(InheritedBranchProtectionDefault { default, org_path, shadowed_by_repo_rule });
        }
        Ok(inherited)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str) -> BranchProtection {
        BranchProtection {
            id: Uuid::new_v4(),
            repo_id: RepoId::generate(),
            pattern: pattern.to_string(),
            block_direct_push: false,
            block_force_push: true,
            required_approvals: 0,
            required_human_approvals: 0,
            required_check_contexts: vec![],
            allowed_pushers: vec![],
            created_at: Utc::now(),
        }
    }

    #[test]
    fn exact_pattern_matches_only_that_branch() {
        let r = rule("main");
        assert!(r.matches("main"));
        assert!(!r.matches("mainline"));
        assert!(!r.matches("dev"));
    }

    #[test]
    fn trailing_star_matches_as_a_prefix() {
        let r = rule("release/*");
        assert!(r.matches("release/1.0"));
        assert!(r.matches("release/"));
        assert!(!r.matches("release"), "the prefix itself without the separator should not match");
        assert!(!r.matches("hotfix/1.0"));
    }

    #[test]
    fn bare_star_matches_every_branch() {
        let r = rule("*");
        assert!(r.matches("main"));
        assert!(r.matches("anything"));
    }

    #[test]
    fn matching_rule_ignores_non_branch_refs() {
        let rules = vec![rule("*")];
        assert!(matching_rule(&rules, "refs/tags/v1.0.0").is_none());
        assert!(matching_rule(&rules, "refs/heads/main").is_some());
    }

    #[test]
    fn matching_rule_prefers_the_more_specific_pattern() {
        let broad = rule("release/*");
        let narrow = rule("release/1.0");
        let rules = vec![broad.clone(), narrow.clone()];

        let found = matching_rule(&rules, "refs/heads/release/1.0").unwrap();
        assert_eq!(found.pattern, "release/1.0", "the exact, longer pattern should win over the wildcard");

        let found_other = matching_rule(&rules, "refs/heads/release/2.0").unwrap();
        assert_eq!(found_other.pattern, "release/*", "only the wildcard matches a different release line");
    }

    #[tokio::test]
    async fn create_then_list_then_delete_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        let repos = PostgresBranchProtectionRepository::new(pool);

        let created = repos.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &[], &[]).await.unwrap();
        assert_eq!(created.pattern, "main");
        assert!(created.block_direct_push);
        assert!(created.block_force_push);

        let listed = repos.list_rules(repo_id).await.unwrap();
        assert_eq!(listed, vec![created.clone()]);

        repos.delete_rule(repo_id, created.id).await.unwrap();
        assert!(repos.list_rules(repo_id).await.unwrap().is_empty());
    }

    /// GitHub/Bitbucket-style "restrict who can push" -- the allowlist
    /// round-trips the same way `required_approvals`/`required_human_approvals`
    /// already do, storing both grammar shapes `org_role_binding.subject`
    /// uses (a bare identity subject, and `team:<keycloak_group_id>`).
    #[tokio::test]
    async fn allowed_pushers_round_trips_both_subject_shapes() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        let repos = PostgresBranchProtectionRepository::new(pool);

        let required_checks = vec!["ci/build".to_string(), "ci/security".to_string()];
        let pushers = vec!["alice".to_string(), "team:release-managers".to_string()];
        let created = repos.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 0, 0, &required_checks, &pushers).await.unwrap();
        assert_eq!(created.allowed_pushers, pushers);
        assert_eq!(created.required_check_contexts, required_checks);

        let listed = repos.list_rules(repo_id).await.unwrap();
        assert_eq!(listed[0].allowed_pushers, pushers);
        assert_eq!(listed[0].required_check_contexts, required_checks);
    }

    /// NF-41: `required_human_approvals` round-trips like every other
    /// column, independently of `required_approvals` (the two are not
    /// coupled at the schema layer -- a rule can require more/fewer/the
    /// same number of each, since nothing enforces a relationship
    /// between them yet).
    #[tokio::test]
    async fn required_human_approvals_round_trips_independently_of_required_approvals() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        let repos = PostgresBranchProtectionRepository::new(pool);

        let created = repos.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 3, 1, &[], &[]).await.unwrap();
        assert_eq!(created.required_approvals, 3);
        assert_eq!(created.required_human_approvals, 1);

        let listed = repos.list_rules(repo_id).await.unwrap();
        assert_eq!(listed[0].required_approvals, 3);
        assert_eq!(listed[0].required_human_approvals, 1);
    }

    #[tokio::test]
    async fn the_same_pattern_cannot_be_registered_twice_on_one_repo() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 0, 0, &[], &[]).await.unwrap();
        let err = repos.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &[], &[]).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a uniqueness violation, got {err:?}");
    }

    #[tokio::test]
    async fn the_same_pattern_is_fine_on_two_different_repos() {
        let pool = test_support::ephemeral_db_pool().await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_rule(Uuid::new_v4(), RepoId::generate(), "main", false, true, 0, 0, &[], &[]).await.unwrap();
        repos.create_rule(Uuid::new_v4(), RepoId::generate(), "main", false, true, 0, 0, &[], &[]).await.unwrap();
    }

    #[tokio::test]
    async fn deleting_an_unknown_rule_is_not_found_not_a_silent_success() {
        let pool = test_support::ephemeral_db_pool().await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        let err = repos.delete_rule(RepoId::generate(), Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn deleting_a_rule_scoped_to_the_wrong_repo_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        let created = repos.create_rule(Uuid::new_v4(), RepoId::generate(), "main", false, true, 0, 0, &[], &[]).await.unwrap();
        let other_repo = RepoId::generate();

        let err = repos.delete_rule(other_repo, created.id).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "a rule id from a different repo must not be deletable");
    }

    // ------------------------------------------------------------------
    // Org-level defaults + `list_effective_rules`'s own inheritance
    // resolution (backlog item 6).
    // ------------------------------------------------------------------

    fn unique_path(prefix: &str) -> common::RepoPath {
        common::RepoPath::new(format!("{prefix}-{}", Uuid::new_v4().simple())).unwrap()
    }

    /// A `(root_org, child_org, repo_under_child)` fixture — the same
    /// two-level shape `lib.rs`'s own
    /// `list_permissions_returns_inherited_bindings_most_specific_first`
    /// test already established for `org_role_binding` inheritance,
    /// reused here for the identical reason: proving nearest-ancestor-wins
    /// needs at least two real org levels between the repo and the root.
    async fn nested_org_with_repo(pool: &PgPool) -> (OrgId, OrgId, RepoId) {
        use crate::organization::{OrganizationRepository, PostgresOrganizationRepository};
        use crate::{MetadataRepository, PostgresMetadataRepository};
        use common::OrgSlug;

        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let metadata = PostgresMetadataRepository::new(pool.clone());
        let slug = |p: &str| OrgSlug::new(format!("{p}_{}", Uuid::new_v4().simple())).unwrap();

        let root = OrgId::generate();
        orgs.create_organization(root, None, "Root", slug("root")).await.unwrap();
        let child = OrgId::generate();
        orgs.create_organization(child, Some(root), "Child", slug("child")).await.unwrap();

        let repo_id = RepoId::generate();
        metadata.create_repository(repo_id, unique_path("scoped"), Some(child.as_uuid()), "/data/repos/scoped.git").await.unwrap();

        (root, child, repo_id)
    }

    /// The human/agent-facing view: names which org path each inherited
    /// default came from, and flags the one a repo-level rule shadows —
    /// proven both directions (a real, unshadowed inherited default; a
    /// real, shadowed one) in the same test, since they're two branches
    /// of the identical `WHERE` clause in `list_inherited_defaults`'s own
    /// SQL, not two independent code paths worth separate fixtures.
    #[tokio::test]
    async fn list_inherited_defaults_names_the_org_path_and_flags_a_shadowed_pattern() {
        use crate::organization::{OrganizationRepository, PostgresOrganizationRepository};
        use crate::{MetadataRepository, PostgresMetadataRepository};
        use common::OrgSlug;

        let pool = test_support::ephemeral_db_pool().await;
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let metadata = PostgresMetadataRepository::new(pool.clone());
        let repos = PostgresBranchProtectionRepository::new(pool);
        let slug = |p: &str| OrgSlug::new(format!("{p}_{}", Uuid::new_v4().simple())).unwrap();

        let root = OrgId::generate();
        let root_org = orgs.create_organization(root, None, "Root", slug("root")).await.unwrap();
        let repo_id = RepoId::generate();
        metadata.create_repository(repo_id, unique_path("scoped"), Some(root.as_uuid()), "/data/repos/scoped.git").await.unwrap();

        repos.create_org_default(Uuid::new_v4(), root, "main", true, true, 2, 0, &[], &[]).await.unwrap();
        repos.create_org_default(Uuid::new_v4(), root, "release/*", false, true, 1, 0, &[], &[]).await.unwrap();
        repos.create_rule(Uuid::new_v4(), repo_id, "main", false, false, 0, 0, &[], &[]).await.unwrap();

        let inherited = repos.list_inherited_defaults(repo_id).await.unwrap();
        assert_eq!(inherited.len(), 2, "both org defaults are listed, even the shadowed one: {inherited:?}");

        let main_entry = inherited.iter().find(|e| e.default.pattern == "main").unwrap();
        assert_eq!(main_entry.org_path, root_org.path);
        assert!(main_entry.shadowed_by_repo_rule, "the repo's own 'main' rule shadows this inherited default");

        let release_entry = inherited.iter().find(|e| e.default.pattern == "release/*").unwrap();
        assert_eq!(release_entry.org_path, root_org.path);
        assert!(!release_entry.shadowed_by_repo_rule, "no repo-level rule names this pattern");
    }

    #[tokio::test]
    async fn create_then_list_then_delete_org_default_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let (root, _child, _repo_id) = nested_org_with_repo(&pool).await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        let created = repos.create_org_default(Uuid::new_v4(), root, "main", true, true, 2, 1, &[], &[]).await.unwrap();
        assert_eq!(created.pattern, "main");
        assert_eq!(created.required_approvals, 2);

        let listed = repos.list_org_defaults(root).await.unwrap();
        assert_eq!(listed, vec![created.clone()]);

        repos.delete_org_default(root, created.id).await.unwrap();
        assert!(repos.list_org_defaults(root).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_repo_with_no_rules_of_its_own_inherits_the_org_root_default() {
        let pool = test_support::ephemeral_db_pool().await;
        let (root, _child, repo_id) = nested_org_with_repo(&pool).await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_org_default(Uuid::new_v4(), root, "main", true, true, 2, 0, &[], &[]).await.unwrap();

        let effective = repos.list_effective_rules(repo_id).await.unwrap();
        assert_eq!(effective.len(), 1);
        assert_eq!(effective[0].pattern, "main");
        assert_eq!(effective[0].required_approvals, 2, "the inherited default's own fields must come through unchanged");
        assert_eq!(effective[0].repo_id, repo_id, "an inherited row is reported against the repo it applies to, not the org it came from");
    }

    /// The core inheritance proof: the child org's own default for a
    /// pattern shadows the root's default for the *same* pattern (nearest
    /// ancestor wins), while a pattern the child never declares still
    /// falls through to the root's own default.
    #[tokio::test]
    async fn a_closer_org_defaults_pattern_shadows_a_more_distant_ancestors_default_for_the_same_pattern() {
        let pool = test_support::ephemeral_db_pool().await;
        let (root, child, repo_id) = nested_org_with_repo(&pool).await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_org_default(Uuid::new_v4(), root, "main", true, true, 5, 0, &[], &[]).await.unwrap();
        repos.create_org_default(Uuid::new_v4(), child, "main", false, true, 1, 0, &[], &[]).await.unwrap();
        repos.create_org_default(Uuid::new_v4(), root, "release/*", false, true, 3, 0, &[], &[]).await.unwrap();

        let effective = repos.list_effective_rules(repo_id).await.unwrap();
        assert_eq!(effective.len(), 2, "one effective rule per distinct pattern, not one per declaring org: {effective:?}");

        let main_rule = effective.iter().find(|r| r.pattern == "main").unwrap();
        assert_eq!(main_rule.required_approvals, 1, "the child org's own default for 'main' must win over the root's");
        assert!(!main_rule.block_direct_push, "must be the child's own flags, not the root's");

        let release_rule = effective.iter().find(|r| r.pattern == "release/*").unwrap();
        assert_eq!(release_rule.required_approvals, 3, "a pattern only the root declares still inherits from the root");
    }

    #[tokio::test]
    async fn an_explicit_repo_level_rule_overrides_an_inherited_org_default_for_the_identical_pattern() {
        let pool = test_support::ephemeral_db_pool().await;
        let (root, _child, repo_id) = nested_org_with_repo(&pool).await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_org_default(Uuid::new_v4(), root, "main", true, true, 5, 0, &[], &[]).await.unwrap();
        repos.create_rule(Uuid::new_v4(), repo_id, "main", false, false, 0, 0, &[], &[]).await.unwrap();

        let effective = repos.list_effective_rules(repo_id).await.unwrap();
        assert_eq!(effective.len(), 1, "the repo's own rule replaces the inherited default outright, never merges with it: {effective:?}");
        assert_eq!(effective[0].required_approvals, 0, "must be the repo's own explicit rule, not the inherited default");
        assert!(!effective[0].block_direct_push);
        assert!(!effective[0].block_force_push);
    }

    #[tokio::test]
    async fn a_repo_level_rule_for_a_different_pattern_does_not_shadow_an_inherited_default() {
        let pool = test_support::ephemeral_db_pool().await;
        let (root, _child, repo_id) = nested_org_with_repo(&pool).await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_org_default(Uuid::new_v4(), root, "main", true, true, 5, 0, &[], &[]).await.unwrap();
        repos.create_rule(Uuid::new_v4(), repo_id, "hotfix/*", true, true, 0, 0, &[], &[]).await.unwrap();

        let effective = repos.list_effective_rules(repo_id).await.unwrap();
        assert_eq!(effective.len(), 2, "both the repo's own rule and the unrelated inherited default must be present: {effective:?}");
        assert!(effective.iter().any(|r| r.pattern == "main" && r.required_approvals == 5));
        assert!(effective.iter().any(|r| r.pattern == "hotfix/*"));
    }

    #[tokio::test]
    async fn an_org_less_repository_has_no_inherited_rules() {
        use crate::{MetadataRepository, PostgresMetadataRepository};

        let pool = test_support::ephemeral_db_pool().await;
        let metadata = PostgresMetadataRepository::new(pool.clone());
        let repo_id = RepoId::generate();
        metadata.create_repository(repo_id, unique_path("orgless"), None, "/data/repos/orgless.git").await.unwrap();
        let repos = PostgresBranchProtectionRepository::new(pool);

        assert_eq!(repos.list_effective_rules(repo_id).await.unwrap(), vec![], "no org tree to inherit from -- empty, not an error");
    }
}
