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
//! (`task_tracker`, this crate's own sibling module as of UI-8d) is "best-effort and async" (this
//! section's own words) — a tracker outage delays the title, never
//! blocks the commit from being indexed or the reference from being
//! recorded.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// RFC 3986's own "unreserved" set (`ALPHA / DIGIT / "-" / "." / "_" /
/// "~"`) passes through unescaped, so a common ticket key like
/// `"ACME-123"` stays readable in the resolved URL; everything else
/// (spaces, `#`, ...) gets percent-encoded.
const URL_PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReferencePattern {
    pub id: Uuid,
    pub org_id: Uuid,
    pub tracker_name: String,
    pub pattern: String,
    /// UI-8a: an org-supplied URL shape for this tracker (e.g.
    /// `"https://acme.atlassian.net/browse/{ref}"`) -- `None` for a
    /// pattern that predates this column, or one an org simply never
    /// configured a link for. [`resolve_reference_url`] does the actual
    /// `{ref}` substitution.
    pub url_template: Option<String>,
}

/// Substitutes the literal `{ref}` placeholder in `url_template` with
/// `reference_text` (the whole matched string, e.g. `"ACME-123"` --
/// exactly what [`extract_references`] itself returns, so a frontend
/// never has to re-derive or re-parse anything from the raw text),
/// percent-encoded for a URL path segment first -- a reference text like
/// `"Fixes #42"` (a real, already-supported match shape, see
/// `two_different_trackers_own_patterns_both_apply` below) would
/// otherwise corrupt the URL via its own `#`/space. Not a real
/// templating engine: one placeholder, one substitution, matching the
/// task doc's own "`{ref}` substitution" scope -- a genuine template
/// language would be real, unrequested scope for a single field.
pub fn resolve_reference_url(url_template: &str, reference_text: &str) -> String {
    let encoded = utf8_percent_encode(reference_text, URL_PATH_SEGMENT).to_string();
    url_template.replace("{ref}", &encoded)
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
        url_template: Option<&str>,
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

    /// "Наброски" idea #4 (`tasks/impr_and_errors.md`): the reverse of
    /// [`list_references`](Self::list_references) -- every commit in this
    /// repo whose extracted text exactly matches `reference_text`, oldest
    /// first (the same order a real "when was this task first touched,
    /// and what happened to it since" read wants). Exact match, not a
    /// substring/regex search -- `reference_text` is already the fully
    /// extracted, normalized match `extract_references` recorded, so a
    /// caller who read it off one commit (or a task-tracker key it
    /// already knows verbatim) can look it up as-is.
    async fn list_references_by_text(&self, repo_id: RepoId, reference_text: &str) -> Result<Vec<TaskReference>>;
}

pub struct PostgresTaskReferenceRepository {
    pool: PgPool,
}

impl PostgresTaskReferenceRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type PatternRow = (Uuid, Uuid, String, String, Option<String>);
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
        url_template: row.4,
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
        url_template: Option<&str>,
    ) -> Result<TaskReferencePattern> {
        let row: PatternRow = sqlx::query_as(
            "INSERT INTO task_reference_pattern (id, org_id, tracker_name, pattern, url_template) VALUES ($1, $2, $3, $4, $5) \
             RETURNING id, org_id, tracker_name, pattern, url_template",
        )
        .bind(id)
        .bind(org_id)
        .bind(tracker_name)
        .bind(pattern)
        .bind(url_template)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row_to_pattern(row))
    }

    async fn list_patterns(&self, org_id: Uuid) -> Result<Vec<TaskReferencePattern>> {
        let rows: Vec<PatternRow> = sqlx::query_as("SELECT id, org_id, tracker_name, pattern, url_template FROM task_reference_pattern WHERE org_id = $1 ORDER BY created_at")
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

    async fn list_references_by_text(&self, repo_id: RepoId, reference_text: &str) -> Result<Vec<TaskReference>> {
        let rows: Vec<ReferenceRow> = sqlx::query_as(
            "SELECT id, repo_id, sha, reference_text, tracker_name, resolved_title, created_at \
             FROM task_reference WHERE repo_id = $1 AND reference_text = $2 ORDER BY created_at",
        )
        .bind(repo_id.as_uuid())
        .bind(reference_text)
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
            url_template: None,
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
    // resolve_reference_url
    // ------------------------------------------------------------------

    #[test]
    fn a_plain_ticket_key_substitutes_readably_with_no_encoding_noise() {
        assert_eq!(
            resolve_reference_url("https://acme.atlassian.net/browse/{ref}", "ACME-123"),
            "https://acme.atlassian.net/browse/ACME-123"
        );
    }

    #[test]
    fn a_reference_text_with_url_unsafe_characters_is_percent_encoded() {
        // "Fixes #42" is a real, already-supported match shape (see
        // `two_different_trackers_own_patterns_both_apply` above) --
        // substituted raw, its own `#` would truncate the URL into a
        // fragment and the space would break it outright.
        assert_eq!(
            resolve_reference_url("https://tracker.example/issues?q={ref}", "Fixes #42"),
            "https://tracker.example/issues?q=Fixes%20%2342"
        );
    }

    #[test]
    fn a_template_with_no_ref_placeholder_is_returned_unchanged() {
        assert_eq!(
            resolve_reference_url("https://tracker.example/all-issues", "ACME-123"),
            "https://tracker.example/all-issues"
        );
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
            .create_pattern(
                Uuid::new_v4(),
                org_id,
                "jira",
                r"[A-Z]+-[0-9]+",
                Some("https://acme.atlassian.net/browse/{ref}"),
            )
            .await
            .unwrap();
        assert_eq!(
            created.url_template.as_deref(),
            Some("https://acme.atlassian.net/browse/{ref}")
        );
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

    /// "Наброски" idea #4: the reverse lookup -- given task text, find
    /// every commit that references it, oldest first, scoped to one repo
    /// (a different repo's identical reference text must never leak in).
    #[tokio::test]
    async fn list_references_by_text_finds_every_matching_commit_oldest_first_scoped_to_its_own_repo() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let other_repo_id = make_repo(&pool).await;
        let repo = PostgresTaskReferenceRepository::new(pool);
        let sha1 = a_sha();
        let sha2 = Oid::new("2222222222222222222222222222222222222222".to_string()).unwrap();

        repo.upsert_reference(Uuid::new_v4(), repo_id, &sha1, "ACME-123", "jira").await.unwrap();
        // A real ordering gap the assertion below would miss if this
        // insert order accidentally matched (repo, sha, reference_text)
        // creation order -- upserting sha2 (chronologically the later
        // commit) before adding an unrelated reference to sha1 for a
        // different task, so "oldest first" is really read off
        // task_reference.created_at, not insertion order into the vec.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        repo.upsert_reference(Uuid::new_v4(), repo_id, &sha2, "ACME-123", "jira").await.unwrap();
        repo.upsert_reference(Uuid::new_v4(), repo_id, &sha1, "ACME-999", "jira").await.unwrap();
        repo.upsert_reference(Uuid::new_v4(), other_repo_id, &sha1, "ACME-123", "jira").await.unwrap();

        let found = repo.list_references_by_text(repo_id, "ACME-123").await.unwrap();
        assert_eq!(found.len(), 2, "must find both commits referencing ACME-123 in this repo, and no others: {found:?}");
        assert_eq!(found[0].sha, sha1, "sha1 was referenced first, so it must come first");
        assert_eq!(found[1].sha, sha2);
        assert!(found.iter().all(|r| r.repo_id == repo_id), "no row from other_repo_id must leak in: {found:?}");

        assert!(repo.list_references_by_text(repo_id, "NO-SUCH-TASK").await.unwrap().is_empty());
    }
}
