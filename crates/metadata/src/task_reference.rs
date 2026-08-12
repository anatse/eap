//! `TASK_REFERENCE` (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8) —
//! org-configurable regex extraction of external task references
//! (`"ACME-123"`, `"Fixes #123"`) from commit messages. Two concerns,
//! one module: [`TaskReferencePattern`] rows (what an org configured)
//! and [`TaskReference`] rows (what got matched); [`extract_references`]
//! is the pure regex logic in between, with no I/O — the P2-6 indexer
//! calls it directly, and it has its own fixture suite here.
//!
//! **`resolved_title` is filled in separately from extraction, and may
//! stay `NULL` indefinitely — that's not a failure state.** `resolve()`
//! (`apps/server::task_tracker`) is "best-effort and async" (this
//! section's own words) — a tracker outage delays the title, never
//! blocks the commit from being indexed or the reference from being
//! recorded.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use regex::Regex;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReferencePattern {
    pub id: Uuid,
    pub org_id: Uuid,
    pub tracker_name: String,
    pub pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReference {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub sha: Oid,
    pub reference_text: String,
    pub tracker_name: String,
    pub resolved_title: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Every distinct `(tracker_name, matched text)` pair found in `message`
/// across all of `patterns`, in pattern order then match order,
/// deduplicated (a message matching the same reference under two
/// different patterns, or twice under one, is recorded once). A pattern
/// that isn't a valid regex is skipped, not a hard error — one org's
/// typo'd pattern must not stop every other org's extraction (this
/// module is called once per commit, for whichever org owns that
/// commit's repo, but the tolerance is the same principle `codeowners`'s
/// parser already applies to a malformed line).
pub fn extract_references(
    patterns: &[TaskReferencePattern],
    message: &str,
) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for p in patterns {
        let Ok(re) = Regex::new(&p.pattern) else {
            continue;
        };
        for m in re.find_iter(message) {
            let key = (p.tracker_name.clone(), m.as_str().to_string());
            if seen.insert(key.clone()) {
                result.push(key);
            }
        }
    }
    result
}

#[async_trait]
pub trait TaskReferenceRepository: Send + Sync {
    async fn create_pattern(
        &self,
        id: Uuid,
        org_id: Uuid,
        tracker_name: &str,
        pattern: &str,
    ) -> Result<TaskReferencePattern>;
    async fn list_patterns(&self, org_id: Uuid) -> Result<Vec<TaskReferencePattern>>;
    async fn delete_pattern(&self, org_id: Uuid, id: Uuid) -> Result<()>;

    /// Idempotent upsert on `(repo_id, sha, reference_text)` — a
    /// commit's message never changes once committed, so re-extracting
    /// from the same commit is always a no-op re-insert, the same
    /// discipline `commit_index`'s own upsert uses for the identical
    /// reason.
    async fn upsert_reference(
        &self,
        id: Uuid,
        repo_id: RepoId,
        sha: &Oid,
        reference_text: &str,
        tracker_name: &str,
    ) -> Result<TaskReference>;

    /// `NotFound` if no such reference was ever extracted — `resolve()`
    /// only ever titles a reference `extract_references` already
    /// recorded, never invents a new row.
    async fn set_resolved_title(
        &self,
        repo_id: RepoId,
        sha: &Oid,
        reference_text: &str,
        title: &str,
    ) -> Result<()>;

    async fn list_references(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<TaskReference>>;
}

pub struct PostgresTaskReferenceRepository {
    pool: PgPool,
}

impl PostgresTaskReferenceRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type PatternRow = (Uuid, Uuid, String, String);
type ReferenceRow = (
    Uuid,
    Uuid,
    String,
    String,
    String,
    Option<String>,
    DateTime<Utc>,
);

fn row_to_pattern(row: PatternRow) -> TaskReferencePattern {
    TaskReferencePattern {
        id: row.0,
        org_id: row.1,
        tracker_name: row.2,
        pattern: row.3,
    }
}

fn row_to_reference(row: ReferenceRow) -> Result<TaskReference> {
    Ok(TaskReference {
        id: row.0,
        repo_id: RepoId::new(row.1),
        sha: Oid::new(row.2)?,
        reference_text: row.3,
        tracker_name: row.4,
        resolved_title: row.5,
        created_at: row.6,
    })
}

#[async_trait]
impl TaskReferenceRepository for PostgresTaskReferenceRepository {
    async fn create_pattern(
        &self,
        id: Uuid,
        org_id: Uuid,
        tracker_name: &str,
        pattern: &str,
    ) -> Result<TaskReferencePattern> {
        let row: PatternRow = sqlx::query_as(
            "INSERT INTO task_reference_pattern (id, org_id, tracker_name, pattern) VALUES ($1, $2, $3, $4) \
             RETURNING id, org_id, tracker_name, pattern",
        )
        .bind(id)
        .bind(org_id)
        .bind(tracker_name)
        .bind(pattern)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_pattern(row))
    }

    async fn list_patterns(&self, org_id: Uuid) -> Result<Vec<TaskReferencePattern>> {
        let rows: Vec<PatternRow> = sqlx::query_as("SELECT id, org_id, tracker_name, pattern FROM task_reference_pattern WHERE org_id = $1 ORDER BY created_at")
            .bind(org_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows.into_iter().map(row_to_pattern).collect())
    }

    async fn delete_pattern(&self, org_id: Uuid, id: Uuid) -> Result<()> {
        let result =
            sqlx::query("DELETE FROM task_reference_pattern WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("task reference pattern {id}")));
        }
        Ok(())
    }

    async fn upsert_reference(
        &self,
        id: Uuid,
        repo_id: RepoId,
        sha: &Oid,
        reference_text: &str,
        tracker_name: &str,
    ) -> Result<TaskReference> {
        let row: ReferenceRow = sqlx::query_as(
            "INSERT INTO task_reference (id, repo_id, sha, reference_text, tracker_name) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (repo_id, sha, reference_text) DO UPDATE SET tracker_name = EXCLUDED.tracker_name \
             RETURNING id, repo_id, sha, reference_text, tracker_name, resolved_title, created_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .bind(reference_text)
        .bind(tracker_name)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        row_to_reference(row)
    }

    async fn set_resolved_title(
        &self,
        repo_id: RepoId,
        sha: &Oid,
        reference_text: &str,
        title: &str,
    ) -> Result<()> {
        let result = sqlx::query("UPDATE task_reference SET resolved_title = $4 WHERE repo_id = $1 AND sha = $2 AND reference_text = $3")
            .bind(repo_id.as_uuid())
            .bind(sha.as_str())
            .bind(reference_text)
            .bind(title)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!(
                "task reference {reference_text:?} on {repo_id}/{sha}"
            )));
        }
        Ok(())
    }

    async fn list_references(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<TaskReference>> {
        let rows: Vec<ReferenceRow> = sqlx::query_as(
            "SELECT id, repo_id, sha, reference_text, tracker_name, resolved_title, created_at \
             FROM task_reference WHERE repo_id = $1 AND sha = $2 ORDER BY created_at",
        )
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_reference).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // extract_references -- a real fixture suite, the same discipline
    // codeowners.rs's own matcher uses.
    // ------------------------------------------------------------------

    fn pattern(tracker: &str, pattern: &str) -> TaskReferencePattern {
        TaskReferencePattern {
            id: Uuid::new_v4(),
            org_id: Uuid::new_v4(),
            tracker_name: tracker.to_string(),
            pattern: pattern.to_string(),
        }
    }

    #[test]
    fn a_jira_style_project_key_is_extracted() {
        let patterns = vec![pattern("jira", r"[A-Z]+-[0-9]+")];
        let refs = extract_references(&patterns, "Fixes ACME-123 for real this time");
        assert_eq!(refs, vec![("jira".to_string(), "ACME-123".to_string())]);
    }

    #[test]
    fn multiple_distinct_references_in_one_message_are_all_found() {
        let patterns = vec![pattern("jira", r"[A-Z]+-[0-9]+")];
        let refs = extract_references(&patterns, "Fixes ACME-123 and also ACME-456");
        assert_eq!(
            refs,
            vec![
                ("jira".to_string(), "ACME-123".to_string()),
                ("jira".to_string(), "ACME-456".to_string())
            ]
        );
    }

    #[test]
    fn the_same_reference_matched_twice_is_deduplicated() {
        let patterns = vec![pattern("jira", r"[A-Z]+-[0-9]+")];
        let refs = extract_references(&patterns, "ACME-123, still about ACME-123");
        assert_eq!(refs, vec![("jira".to_string(), "ACME-123".to_string())]);
    }

    #[test]
    fn no_match_is_an_empty_list_not_an_error() {
        let patterns = vec![pattern("jira", r"[A-Z]+-[0-9]+")];
        assert!(extract_references(&patterns, "just a plain commit message").is_empty());
    }

    #[test]
    fn two_different_trackers_own_patterns_both_apply() {
        let patterns = vec![
            pattern("jira", r"[A-Z]+-[0-9]+"),
            pattern("platform", r"Fixes #[0-9]+"),
        ];
        let refs = extract_references(&patterns, "Fixes #42, also references ACME-7");
        assert_eq!(refs.len(), 2);
        assert!(refs.contains(&("platform".to_string(), "Fixes #42".to_string())));
        assert!(refs.contains(&("jira".to_string(), "ACME-7".to_string())));
    }

    #[test]
    fn a_malformed_pattern_is_skipped_not_a_panic() {
        let patterns = vec![
            pattern("broken", "[unclosed"),
            pattern("jira", r"[A-Z]+-[0-9]+"),
        ];
        let refs = extract_references(&patterns, "ACME-1");
        assert_eq!(
            refs,
            vec![("jira".to_string(), "ACME-1".to_string())],
            "the broken pattern should be skipped, not crash extraction for every other pattern"
        );
    }

    #[test]
    fn no_patterns_at_all_is_an_empty_list() {
        assert!(extract_references(&[], "ACME-123").is_empty());
    }

    // ------------------------------------------------------------------
    // Repository tests
    // ------------------------------------------------------------------

    async fn make_org(pool: &PgPool) -> Uuid {
        let org_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO organization (id, name, slug, path) VALUES ($1, 'Test', $2, $2::ltree)",
        )
        .bind(org_id)
        .bind(format!("org{}", org_id.simple()))
        .execute(pool)
        .await
        .unwrap();
        org_id
    }

    async fn make_repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        repo_id
    }

    fn a_sha() -> Oid {
        Oid::new("a".repeat(40)).unwrap()
    }

    #[tokio::test]
    async fn pattern_create_list_delete_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let org_id = make_org(&pool).await;
        let repo = PostgresTaskReferenceRepository::new(pool);

        let created = repo
            .create_pattern(Uuid::new_v4(), org_id, "jira", r"[A-Z]+-[0-9]+")
            .await
            .unwrap();
        let listed = repo.list_patterns(org_id).await.unwrap();
        assert_eq!(listed, vec![created.clone()]);

        repo.delete_pattern(org_id, created.id).await.unwrap();
        assert!(repo.list_patterns(org_id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn deleting_an_unknown_pattern_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let org_id = make_org(&pool).await;
        let repo = PostgresTaskReferenceRepository::new(pool);
        let err = repo
            .delete_pattern(org_id, Uuid::new_v4())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn upserting_the_same_reference_twice_is_a_harmless_no_op() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresTaskReferenceRepository::new(pool);
        let sha = a_sha();

        repo.upsert_reference(Uuid::new_v4(), repo_id, &sha, "ACME-123", "jira")
            .await
            .unwrap();
        repo.upsert_reference(Uuid::new_v4(), repo_id, &sha, "ACME-123", "jira")
            .await
            .unwrap();

        let listed = repo.list_references(repo_id, &sha).await.unwrap();
        assert_eq!(listed.len(), 1);
    }

    #[tokio::test]
    async fn set_resolved_title_updates_an_existing_reference() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresTaskReferenceRepository::new(pool);
        let sha = a_sha();

        let created = repo
            .upsert_reference(Uuid::new_v4(), repo_id, &sha, "ACME-123", "jira")
            .await
            .unwrap();
        assert!(created.resolved_title.is_none());

        repo.set_resolved_title(repo_id, &sha, "ACME-123", "Fix the thing")
            .await
            .unwrap();
        let listed = repo.list_references(repo_id, &sha).await.unwrap();
        assert_eq!(listed[0].resolved_title.as_deref(), Some("Fix the thing"));
    }

    #[tokio::test]
    async fn set_resolved_title_on_an_unextracted_reference_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresTaskReferenceRepository::new(pool);
        let err = repo
            .set_resolved_title(repo_id, &a_sha(), "ACME-999", "x")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    }
}
