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
use common::{Error, RepoId, Result};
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

type Row = (Uuid, Uuid, String, bool, bool, DateTime<Utc>, i32, i32, Vec<String>);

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
        allowed_pushers: row.8,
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
        allowed_pushers: &[String],
    ) -> Result<BranchProtection> {
        let row: Row = sqlx::query_as(
            "INSERT INTO branch_protection (id, repo_id, pattern, block_direct_push, block_force_push, required_approvals, required_human_approvals, allowed_pushers) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             RETURNING id, repo_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, allowed_pushers",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(pattern)
        .bind(block_direct_push)
        .bind(block_force_push)
        .bind(required_approvals)
        .bind(required_human_approvals)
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
            "SELECT id, repo_id, pattern, block_direct_push, block_force_push, created_at, required_approvals, required_human_approvals, allowed_pushers \
             FROM branch_protection WHERE repo_id = $1 ORDER BY pattern",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        Ok(rows.into_iter().map(row_to_rule).collect())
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

        let created = repos.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &[]).await.unwrap();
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

        let pushers = vec!["alice".to_string(), "team:release-managers".to_string()];
        let created = repos.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 0, 0, &pushers).await.unwrap();
        assert_eq!(created.allowed_pushers, pushers);

        let listed = repos.list_rules(repo_id).await.unwrap();
        assert_eq!(listed[0].allowed_pushers, pushers);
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

        let created = repos.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 3, 1, &[]).await.unwrap();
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

        repos.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 0, 0, &[]).await.unwrap();
        let err = repos.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &[]).await.unwrap_err();
        assert!(matches!(err, Error::Other(_)), "expected a uniqueness violation, got {err:?}");
    }

    #[tokio::test]
    async fn the_same_pattern_is_fine_on_two_different_repos() {
        let pool = test_support::ephemeral_db_pool().await;
        let repos = PostgresBranchProtectionRepository::new(pool);

        repos.create_rule(Uuid::new_v4(), RepoId::generate(), "main", false, true, 0, 0, &[]).await.unwrap();
        repos.create_rule(Uuid::new_v4(), RepoId::generate(), "main", false, true, 0, 0, &[]).await.unwrap();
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

        let created = repos.create_rule(Uuid::new_v4(), RepoId::generate(), "main", false, true, 0, 0, &[]).await.unwrap();
        let other_repo = RepoId::generate();

        let err = repos.delete_rule(other_repo, created.id).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "a rule id from a different repo must not be deletable");
    }
}
