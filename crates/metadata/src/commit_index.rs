//! `COMMIT`/`BRANCH_METADATA` read-model (P2-6, `P2-T5, part 1`,
//! `ARCHITECTURE.md` §4.8). "A read-model, not a second source of
//! truth" — this crate stores rows an `apps/server::indexer` Kafka
//! consumer writes by walking `GitBackend::commit_log`; the git object
//! database remains authoritative, and everything here is rebuildable by
//! replaying `RepositoryUpdated` from the beginning. This module owns
//! the rows only — the walk itself (and the Kafka consumer wiring) lives
//! in `apps/server`, the same split every other metadata submodule uses
//! for policy/enforcement.
//!
//! **Table named `commit_index`, not `commit`** — `COMMIT` is a reserved
//! SQL keyword.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCommit {
    pub sha: Oid,
    pub parents: Vec<Oid>,
    pub author_name: String,
    pub author_email: String,
    pub author_time: DateTime<Utc>,
    pub committer_name: String,
    pub committer_email: String,
    pub committer_time: DateTime<Utc>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedCommit {
    pub repo_id: RepoId,
    pub sha: Oid,
    pub parents: Vec<Oid>,
    pub author_name: String,
    pub author_email: String,
    pub author_time: DateTime<Utc>,
    pub committer_name: String,
    pub committer_email: String,
    pub committer_time: DateTime<Utc>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchMetadataRow {
    pub repo_id: RepoId,
    pub ref_name: String,
    pub is_default: bool,
    pub description: Option<String>,
}

#[async_trait]
pub trait CommitIndexRepository: Send + Sync {
    /// Idempotent: `ON CONFLICT (repo_id, sha) DO NOTHING` — a commit's
    /// content is immutable (its sha *is* the content hash), so there is
    /// never a legitimate update for an existing row, only a harmless
    /// no-op re-insert. This is the whole idempotency mechanism the
    /// task's own DoD asks for — no separate dedup/claim table needed.
    async fn upsert_commits(&self, repo_id: RepoId, commits: &[NewCommit]) -> Result<()>;

    async fn get_commit(&self, repo_id: RepoId, sha: &Oid) -> Result<Option<IndexedCommit>>;

    /// Every commit across every repository, keyset-paginated on the
    /// table's own `(repo_id, sha)` primary key (stable, index-backed —
    /// no `OFFSET` scan cost that grows with how far in the caller
    /// already is). `after` is the previous page's own last row; `None`
    /// starts from the beginning. Exists for exactly one real caller
    /// today: `apps/server`'s cold-start search-index backfill (see
    /// `search_indexer`'s own module doc, "a real backfill path ... is
    /// what a future pass would add for cold-start completeness") — a
    /// full, ordered walk of this read-model is what lets a freshly
    /// booted node's in-memory tantivy index start complete rather than
    /// empty, without needing `search_indexer`'s own Kafka consumer to
    /// replay a growing, unboundedly expensive broker backlog (the
    /// exact cost that `auto.offset.reset = "latest"` was chosen to
    /// avoid in the first place).
    async fn list_all_commits(&self, after: Option<(RepoId, Oid)>, limit: i64) -> Result<Vec<IndexedCommit>>;

    /// Idempotent CAS-free upsert on `(repo_id, ref_name)` — `is_default`
    /// always reflects the caller's latest real `resolve_head` answer;
    /// `description` is left untouched by this method (no API sets it
    /// yet — see this module's own doc) rather than clobbered to `NULL`
    /// on every push.
    async fn upsert_branch_metadata(&self, repo_id: RepoId, ref_name: &str, is_default: bool) -> Result<()>;

    async fn get_branch_metadata(&self, repo_id: RepoId, ref_name: &str) -> Result<Option<BranchMetadataRow>>;

    /// Called when a branch ref is deleted (`RepositoryUpdated` with an
    /// all-zero `new` oid) — a deleted branch has no metadata worth
    /// keeping around. `NotFound` is not an error here; deleting an
    /// already-absent row is a no-op, matching a delete event that could
    /// legitimately be redelivered.
    async fn delete_branch_metadata(&self, repo_id: RepoId, ref_name: &str) -> Result<()>;
}

pub struct PostgresCommitIndexRepository {
    pool: PgPool,
}

impl PostgresCommitIndexRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type CommitRow = (Uuid, String, Vec<String>, String, String, DateTime<Utc>, String, String, DateTime<Utc>, String);

fn row_to_commit(row: CommitRow) -> Result<IndexedCommit> {
    Ok(IndexedCommit {
        repo_id: RepoId::new(row.0),
        sha: Oid::new(row.1)?,
        parents: row.2.into_iter().map(Oid::new).collect::<Result<Vec<_>>>()?,
        author_name: row.3,
        author_email: row.4,
        author_time: row.5,
        committer_name: row.6,
        committer_email: row.7,
        committer_time: row.8,
        message: row.9,
    })
}

#[async_trait]
impl CommitIndexRepository for PostgresCommitIndexRepository {
    async fn upsert_commits(&self, repo_id: RepoId, commits: &[NewCommit]) -> Result<()> {
        if commits.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        for c in commits {
            let parent_strs: Vec<String> = c.parents.iter().map(|p| p.as_str().to_string()).collect();
            sqlx::query(
                "INSERT INTO commit_index \
                 (repo_id, sha, parents, author_name, author_email, author_time, committer_name, committer_email, committer_time, message) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
                 ON CONFLICT (repo_id, sha) DO NOTHING",
            )
            .bind(repo_id.as_uuid())
            .bind(c.sha.as_str())
            .bind(&parent_strs)
            .bind(&c.author_name)
            .bind(&c.author_email)
            .bind(c.author_time)
            .bind(&c.committer_name)
            .bind(&c.committer_email)
            .bind(c.committer_time)
            .bind(&c.message)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn get_commit(&self, repo_id: RepoId, sha: &Oid) -> Result<Option<IndexedCommit>> {
        let row: Option<CommitRow> = sqlx::query_as(
            "SELECT repo_id, sha, parents, author_name, author_email, author_time, committer_name, committer_email, committer_time, message \
             FROM commit_index WHERE repo_id = $1 AND sha = $2",
        )
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row.map(row_to_commit).transpose()
    }

    async fn list_all_commits(&self, after: Option<(RepoId, Oid)>, limit: i64) -> Result<Vec<IndexedCommit>> {
        let rows: Vec<CommitRow> = match after {
            None => {
                sqlx::query_as(
                    "SELECT repo_id, sha, parents, author_name, author_email, author_time, committer_name, committer_email, committer_time, message \
                     FROM commit_index ORDER BY repo_id, sha LIMIT $1",
                )
                .bind(limit)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?
            }
            Some((repo_id, sha)) => {
                sqlx::query_as(
                    "SELECT repo_id, sha, parents, author_name, author_email, author_time, committer_name, committer_email, committer_time, message \
                     FROM commit_index WHERE (repo_id, sha) > ($1, $2) ORDER BY repo_id, sha LIMIT $3",
                )
                .bind(repo_id.as_uuid())
                .bind(sha.as_str())
                .bind(limit)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?
            }
        };
        rows.into_iter().map(row_to_commit).collect()
    }

    async fn upsert_branch_metadata(&self, repo_id: RepoId, ref_name: &str, is_default: bool) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        if is_default {
            // NF-15: a push writing `ref_name` as the new default must
            // also clear any other row this repo still has marked
            // default -- otherwise two rows can end up simultaneously
            // `true` (a stale one left over from before HEAD moved, plus
            // this freshly-pushed ref's own `true`), the exact "two
            // simultaneous defaults" bug this migration's own partial
            // unique index (`branch_metadata_one_default_per_repo`) now
            // also backstops at the DB level. Same transaction as the
            // upsert below, not a separate call -- that index would
            // otherwise reject this upsert outright on a repo that still
            // has a stale `true` row on a different ref.
            sqlx::query("UPDATE branch_metadata SET is_default = false, updated_at = now() WHERE repo_id = $1 AND ref_name <> $2 AND is_default")
                .bind(repo_id.as_uuid())
                .bind(ref_name)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        sqlx::query(
            "INSERT INTO branch_metadata (repo_id, ref_name, is_default) VALUES ($1, $2, $3) \
             ON CONFLICT (repo_id, ref_name) DO UPDATE SET is_default = EXCLUDED.is_default, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(ref_name)
        .bind(is_default)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn get_branch_metadata(&self, repo_id: RepoId, ref_name: &str) -> Result<Option<BranchMetadataRow>> {
        let row: Option<(Uuid, String, bool, Option<String>)> =
            sqlx::query_as("SELECT repo_id, ref_name, is_default, description FROM branch_metadata WHERE repo_id = $1 AND ref_name = $2")
                .bind(repo_id.as_uuid())
                .bind(ref_name)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;

        Ok(row.map(|(repo_id, ref_name, is_default, description)| BranchMetadataRow { repo_id: RepoId::new(repo_id), ref_name, is_default, description }))
    }

    async fn delete_branch_metadata(&self, repo_id: RepoId, ref_name: &str) -> Result<()> {
        sqlx::query("DELETE FROM branch_metadata WHERE repo_id = $1 AND ref_name = $2")
            .bind(repo_id.as_uuid())
            .bind(ref_name)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn commit(sha: &str, parents: &[&str]) -> NewCommit {
        NewCommit {
            sha: Oid::new(sha.repeat(40 / sha.len())).unwrap(),
            parents: parents.iter().map(|p| Oid::new(p.repeat(40 / p.len())).unwrap()).collect(),
            author_name: "Alice".to_string(),
            author_email: "alice@example.com".to_string(),
            author_time: Utc::now(),
            committer_name: "Alice".to_string(),
            committer_email: "alice@example.com".to_string(),
            committer_time: Utc::now(),
            message: format!("commit {sha}"),
        }
    }

    #[tokio::test]
    async fn upsert_then_get_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);

        let c = commit("a", &["b", "c"]);
        repo.upsert_commits(repo_id, std::slice::from_ref(&c)).await.unwrap();

        let fetched = repo.get_commit(repo_id, &c.sha).await.unwrap().unwrap();
        assert_eq!(fetched.sha, c.sha);
        assert_eq!(fetched.parents, c.parents);
        assert_eq!(fetched.parents.len(), 2, "a merge commit's two parents should round-trip in order");
        assert_eq!(fetched.message, c.message);
    }

    #[tokio::test]
    async fn list_all_commits_pages_through_every_commit_via_keyset_cursor() {
        // The one real caller (`apps/server::search_indexer::backfill_from_commit_index`,
        // Phase 7 search-index cold-start fix) walks this in fixed-size
        // pages -- proven here with a page size smaller than the fixture's
        // own commit count, not just a single unbounded call, so the
        // `(repo_id, sha) > (cursor)` keyset logic is actually exercised
        // across a page boundary.
        //
        // This scans *every* repo in the shared ephemeral database, not
        // just this test's own fixture -- under a real `cargo test
        // --workspace` run, other concurrently-running tests' own commits
        // are real, expected noise that can land on either side of any
        // given page boundary (same "assert membership, not an exact page
        // shape" fix `apps/server::organization`'s own
        // `list_root_organizations` test already needed for an identical
        // shared-database reason). So this walks *every* page to
        // exhaustion, filters down to this test's own `repo_id`, and
        // asserts only on that filtered, order-preserved subsequence --
        // proving no row of this test's own three commits was skipped,
        // duplicated, or reordered by the pagination loop, without
        // assuming anything about how many other rows share a page with
        // them.
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);

        repo.upsert_commits(repo_id, &[commit("a", &[]), commit("b", &[]), commit("c", &[])]).await.unwrap();

        let mut cursor = None;
        let mut seen_shas_for_this_repo = Vec::new();
        loop {
            let page = repo.list_all_commits(cursor, 2).await.unwrap();
            assert!(page.len() <= 2, "a page must never exceed the requested limit");
            if page.is_empty() {
                break;
            }
            cursor = page.last().map(|c| (c.repo_id, c.sha.clone()));
            seen_shas_for_this_repo.extend(page.into_iter().filter(|c| c.repo_id == repo_id).map(|c| c.sha));
        }

        assert_eq!(
            seen_shas_for_this_repo,
            vec![commit("a", &[]).sha, commit("b", &[]).sha, commit("c", &[]).sha],
            "all three of this test's own commits must appear exactly once, in sha order, regardless of concurrent noise from other tests"
        );
    }

    #[tokio::test]
    async fn upserting_the_same_commit_twice_is_a_harmless_no_op() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);

        let c = commit("a", &[]);
        repo.upsert_commits(repo_id, std::slice::from_ref(&c)).await.unwrap();
        repo.upsert_commits(repo_id, std::slice::from_ref(&c)).await.unwrap();
        repo.upsert_commits(repo_id, &[c]).await.unwrap();

        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM commit_index WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&repo.pool)
            .await
            .unwrap();
        assert_eq!(count, 1, "re-indexing the same commit three times should still be exactly one row");
    }

    #[tokio::test]
    async fn a_root_commit_has_zero_parents() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);

        let c = commit("a", &[]);
        repo.upsert_commits(repo_id, std::slice::from_ref(&c)).await.unwrap();
        let fetched = repo.get_commit(repo_id, &c.sha).await.unwrap().unwrap();
        assert!(fetched.parents.is_empty());
    }

    #[tokio::test]
    async fn getting_an_unindexed_commit_is_none_not_an_error() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);
        let missing = Oid::new("f".repeat(40)).unwrap();
        assert_eq!(repo.get_commit(repo_id, &missing).await.unwrap(), None);
    }

    #[tokio::test]
    async fn branch_metadata_upsert_then_delete_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);

        repo.upsert_branch_metadata(repo_id, "refs/heads/main", true).await.unwrap();
        let fetched = repo.get_branch_metadata(repo_id, "refs/heads/main").await.unwrap().unwrap();
        assert!(fetched.is_default);
        assert_eq!(fetched.description, None);

        repo.delete_branch_metadata(repo_id, "refs/heads/main").await.unwrap();
        assert_eq!(repo.get_branch_metadata(repo_id, "refs/heads/main").await.unwrap(), None);
    }

    #[tokio::test]
    async fn branch_metadata_upsert_updates_is_default_in_place() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);

        repo.upsert_branch_metadata(repo_id, "refs/heads/main", false).await.unwrap();
        repo.upsert_branch_metadata(repo_id, "refs/heads/main", true).await.unwrap();

        let fetched = repo.get_branch_metadata(repo_id, "refs/heads/main").await.unwrap().unwrap();
        assert!(fetched.is_default, "the second upsert's is_default should win, not the first");

        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM branch_metadata WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&repo.pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn deleting_branch_metadata_that_was_never_indexed_is_not_an_error() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCommitIndexRepository::new(pool);
        repo.delete_branch_metadata(repo_id, "refs/heads/never-existed").await.unwrap();
    }
}
