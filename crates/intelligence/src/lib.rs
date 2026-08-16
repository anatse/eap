//! Code Intelligence Graph (Phase 7, 7B; `ARCHITECTURE.md` §4.13/§6:
//! `intelligence/ # Phase 7 — code-intel graph, embeddings,
//! rationale/provenance read-models`).
//!
//! **What this crate owns, and what it deliberately doesn't.** Parses a
//! real `.scip` protobuf index (the [SCIP](https://sourcegraph.com/scip)
//! format `rust-analyzer scip` — already installed in this environment,
//! confirmed by a real spike before committing to this design — emits)
//! into a queryable Postgres read-model it owns directly
//! (`code_symbol_occurrence`, the same "domain-specific table, not
//! routed through `metadata`" convention `webhook_config`/
//! `personal_access_token`/`agent_provenance` already established). This
//! crate never runs `rust-analyzer` itself, and never checks out a real
//! working tree — both of those are `crates/agentgw`'s job (via
//! `GitBackend::export_worktree`, Phase 7's other new primitive), kept
//! out of this crate on purpose: `intelligence` only ever needs to know
//! how to turn real `.scip` bytes into rows and answer queries over
//! them, which makes its own tests fast and hermetic (see below) and
//! keeps this crate's real dependency surface to `common` + the two SCIP
//! protobuf crates + `sqlx` — no `git` edge at all.
//!
//! **`scip::types::Index` is a `protobuf`-crate message, not `prost`** —
//! found by reading the crate's own `Cargo.toml`, not assumed from
//! `prost` already being a transitive workspace dependency elsewhere.
//! Parsing uses `protobuf::Message::parse_from_bytes`, pinned to the
//! exact `=3.7.2` version `scip` itself requires.
//!
//! **Real unit tests need no `rust-analyzer` subprocess at all** — the
//! same "author a small fixture by hand, using the real wire format,
//! instead of a slow/flaky external-tool round trip" discipline
//! `crates/plugin`'s own inline-WAT tests already established for a
//! different real format (WASM text). Here, a tiny real `scip::types::Index`
//! message is built directly via the crate's own generated struct
//! literals and parsed back through the exact same `index_scip_bytes`
//! path a real `rust-analyzer` run's output would go through.
//!
//! **"Find callers," named honestly.** SCIP occurrences don't carry an
//! explicit call-graph edge (caller function → callee symbol) — a
//! non-definition occurrence of a function's symbol *is* effectively its
//! call site, which is what [`CodeIntelIndex::find_occurrences`] answers,
//! but resolving *which enclosing function* each call site belongs to
//! (true caller-function resolution) needs enclosing-range lookups this
//! first slice doesn't attempt — real, deferred scope, not silently
//! assumed done.

use common::{Error, Oid, RepoId, Result};
use metadata::{CommitIndexRepository, IndexedCommit, MergeRequest, MergeRequestRepository, MrReview, MrReviewRepository, TaskReference, TaskReferenceRepository};
use protobuf::Message;
use scip::types::{Index, SymbolRole};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// One row of `code_symbol_occurrence` — a definition or a reference,
/// both represented the same way (`is_definition` distinguishes them),
/// matching SCIP's own data model rather than a narrower invented one.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Occurrence {
    pub symbol: String,
    pub display_name: Option<String>,
    pub relative_path: String,
    pub is_definition: bool,
    pub start_line: i32,
    pub start_char: i32,
    pub end_line: i32,
    pub end_char: i32,
}

pub struct CodeIntelIndex {
    db_pool: PgPool,
}

impl CodeIntelIndex {
    pub fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }

    /// Parses `scip_bytes` (a real `scip::types::Index` protobuf message,
    /// as `rust-analyzer scip --output <path>` writes it) and replaces
    /// whatever was previously indexed for `(repo_id, commit_sha)` —
    /// delete-then-insert in one transaction, so a re-index (the same
    /// commit indexed twice) is idempotent: the end state after running
    /// this twice for the same input is identical to running it once,
    /// the same discipline `commit_index`/P2-6 already established for
    /// an analogous read-model. Returns the number of occurrences
    /// stored.
    pub async fn index_scip_bytes(&self, repo_id: RepoId, commit_sha: &str, scip_bytes: &[u8]) -> Result<usize> {
        let index = Index::parse_from_bytes(scip_bytes).map_err(|e| Error::InvalidInput(format!("failed to parse SCIP index: {e}")))?;

        let mut rows: Vec<(String, Option<String>, String, bool, i32, i32, i32, i32)> = Vec::new();
        for doc in &index.documents {
            for occ in &doc.occurrences {
                if occ.symbol.is_empty() {
                    continue;
                }
                let Some((start_line, start_char, end_line, end_char)) = normalize_range(&occ.range) else {
                    continue;
                };
                let is_definition = occ.symbol_roles & (SymbolRole::Definition as i32) != 0;
                // Only the document(s) that actually define a symbol
                // carry it in their own `symbols` list (SCIP's own
                // model) -- a plain reference occurrence has no display
                // name of its own, so this is `None` far more often than
                // `Some`, by design, not a bug.
                let display_name =
                    doc.symbols.iter().find(|s| s.symbol == occ.symbol).map(|s| s.display_name.clone()).filter(|n| !n.is_empty());
                rows.push((occ.symbol.clone(), display_name, doc.relative_path.clone(), is_definition, start_line, start_char, end_line, end_char));
            }
        }

        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;
        sqlx::query("DELETE FROM code_symbol_occurrence WHERE repo_id = $1 AND commit_sha = $2")
            .bind(repo_id.as_uuid())
            .bind(commit_sha)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to clear the prior index for this commit: {e}")))?;
        for (symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) in &rows {
            sqlx::query(
                "INSERT INTO code_symbol_occurrence \
                 (repo_id, commit_sha, symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(repo_id.as_uuid())
            .bind(commit_sha)
            .bind(symbol)
            .bind(display_name)
            .bind(relative_path)
            .bind(is_definition)
            .bind(start_line)
            .bind(start_char)
            .bind(end_line)
            .bind(end_char)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to store an occurrence: {e}")))?;
        }
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the index: {e}")))?;

        Ok(rows.len())
    }

    /// `query` matches either a real SCIP symbol string exactly, or a
    /// case-insensitive substring of a defining occurrence's own
    /// `display_name` — exact SCIP symbols
    /// (`"rust-analyzer cargo git 0.0.0 GitBackend#create_repo()."`) are
    /// real and stable but not something a human or an agent should have
    /// to type from memory, so the ergonomic path matters as much as the
    /// precise one. `only_definitions` narrows to definition sites only
    /// (`SymbolRole::Definition`); `false` returns every occurrence,
    /// definitions included — the practical shape of "find references."
    pub async fn find_occurrences(&self, repo_id: RepoId, query: &str, only_definitions: bool) -> Result<Vec<Occurrence>> {
        let like_pattern = format!("%{query}%");
        let rows: Vec<Occurrence> = if only_definitions {
            sqlx::query_as(
                "SELECT symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char \
                 FROM code_symbol_occurrence \
                 WHERE repo_id = $1 AND is_definition = true AND (symbol = $2 OR display_name ILIKE $3) \
                 ORDER BY relative_path, start_line",
            )
            .bind(repo_id.as_uuid())
            .bind(query)
            .bind(&like_pattern)
            .fetch_all(&self.db_pool)
            .await
        } else {
            sqlx::query_as(
                "SELECT symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char \
                 FROM code_symbol_occurrence \
                 WHERE repo_id = $1 AND (symbol = $2 OR symbol IN ( \
                     SELECT symbol FROM code_symbol_occurrence WHERE repo_id = $1 AND display_name ILIKE $3 \
                 )) \
                 ORDER BY relative_path, start_line",
            )
            .bind(repo_id.as_uuid())
            .bind(query)
            .bind(&like_pattern)
            .fetch_all(&self.db_pool)
            .await
        }
        .map_err(|e| Error::Other(format!("failed to query occurrences: {e}")))?;

        Ok(rows)
    }
}

/// One `decision_record` row -- the "why" node this graph adds that
/// nothing else in the schema already captures. Attaches to a commit
/// sha, an MR, or both (`decision_record_must_attach_to_something`'s
/// own `CHECK`) -- never neither, which [`RationaleGraph::create_decision_record`]
/// also validates app-side so a caller gets a clear [`Error::InvalidInput`]
/// instead of a raw constraint-violation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRecord {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub title: String,
    pub body: String,
    pub author_subject: String,
    pub commit_sha: Option<Oid>,
    pub mr_id: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

// sqlx 0.9 requires query strings to be `&'static str` and `RepoId`/`Oid`
// have no `sqlx::Decode` impl -- the same "decode into a plain tuple,
// convert by hand" shape `crates/metadata`'s own repositories already use
// (e.g. `merge_request.rs::row_to_mr`), reused here rather than inventing
// a different pattern for this crate's own new table.
type DecisionRecordRow = (Uuid, Uuid, String, String, String, Option<String>, Option<Uuid>, chrono::DateTime<chrono::Utc>);

fn row_to_decision_record(row: DecisionRecordRow) -> Result<DecisionRecord> {
    Ok(DecisionRecord {
        id: row.0,
        repo_id: RepoId::new(row.1),
        title: row.2,
        body: row.3,
        author_subject: row.4,
        commit_sha: row.5.map(Oid::new).transpose()?,
        mr_id: row.6,
        created_at: row.7,
    })
}

/// The real shape of "why does this commit look like this," resolved for
/// one `(repo_id, sha)`. `merge_request`/`mr_reviews`/`mr_decision_records`
/// are only ever populated when `sha` is itself a real merge commit --
/// `merge_request.merge_commit_oid` is the only persisted link from a
/// commit to the MR it came through, so there is no way to resolve an MR
/// for an arbitrary commit that merely landed *within* one. Named here,
/// not glossed over: a real, honest scope limit, the same "find callers"
/// discipline this crate's own 7B docs already applied to enclosing-range
/// resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RationaleBundle {
    pub commit: Option<IndexedCommit>,
    pub decision_records: Vec<DecisionRecord>,
    pub merge_request: Option<MergeRequest>,
    pub mr_reviews: Vec<MrReview>,
    pub mr_decision_records: Vec<DecisionRecord>,
    pub task_references: Vec<TaskReference>,
}

/// Phase 7, 7D: a traversable graph over mostly-existing data
/// (`ARCHITECTURE.md` §4.13) -- walks the real
/// `commit -> MR -> review -> task reference` edges four already-existing
/// `metadata` repositories answer, plus [`DecisionRecord`], the one
/// genuinely new node this phase adds. Holds `Arc<dyn ...>` trait
/// objects, not concrete `Postgres*` types -- the same "depend on the
/// trait `apps/server::AppState` already holds one of" shape every other
/// cross-crate wiring in this workspace uses.
pub struct RationaleGraph {
    db_pool: PgPool,
    commit_index: Arc<dyn CommitIndexRepository>,
    merge_requests: Arc<dyn MergeRequestRepository>,
    mr_reviews: Arc<dyn MrReviewRepository>,
    task_references: Arc<dyn TaskReferenceRepository>,
}

impl RationaleGraph {
    pub fn new(
        db_pool: PgPool,
        commit_index: Arc<dyn CommitIndexRepository>,
        merge_requests: Arc<dyn MergeRequestRepository>,
        mr_reviews: Arc<dyn MrReviewRepository>,
        task_references: Arc<dyn TaskReferenceRepository>,
    ) -> Self {
        Self { db_pool, commit_index, merge_requests, mr_reviews, task_references }
    }

    /// `commit_sha`/`mr_id`: at least one must be `Some` -- mirrors
    /// `decision_record_must_attach_to_something`, checked here first so
    /// a caller sees [`Error::InvalidInput`], not a raw Postgres
    /// constraint-violation string.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_decision_record(
        &self,
        id: Uuid,
        repo_id: RepoId,
        title: &str,
        body: &str,
        author_subject: &str,
        commit_sha: Option<&Oid>,
        mr_id: Option<Uuid>,
    ) -> Result<DecisionRecord> {
        if commit_sha.is_none() && mr_id.is_none() {
            return Err(Error::InvalidInput("a decision record must attach to a commit_sha, an mr_id, or both".to_string()));
        }
        let row: DecisionRecordRow = sqlx::query_as(
            "INSERT INTO decision_record (id, repo_id, title, body, author_subject, commit_sha, mr_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             RETURNING id, repo_id, title, body, author_subject, commit_sha, mr_id, created_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(title)
        .bind(body)
        .bind(author_subject)
        .bind(commit_sha.map(|s| s.as_str()))
        .bind(mr_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store the decision record: {e}")))?;
        row_to_decision_record(row)
    }

    /// Resolves the full [`RationaleBundle`] for one commit: the commit
    /// itself (via [`CommitIndexRepository::get_commit`]), any decision
    /// records attached directly to `sha`, and -- only if `sha` is itself
    /// a real merge commit (via the new
    /// [`MergeRequestRepository::find_by_merge_commit`]) -- that MR's
    /// reviews, its own decision records, and `sha`'s task references
    /// (via [`TaskReferenceRepository::list_references`]).
    pub async fn rationale_for_commit(&self, repo_id: RepoId, sha: &Oid) -> Result<RationaleBundle> {
        let commit = self.commit_index.get_commit(repo_id, sha).await?;
        let decision_records = self.decision_records_for_commit(repo_id, sha).await?;
        let task_references = self.task_references.list_references(repo_id, sha).await?;

        let merge_request = self.merge_requests.find_by_merge_commit(repo_id, sha).await?;
        let (mr_reviews, mr_decision_records) = match &merge_request {
            Some(mr) => (self.mr_reviews.list_reviews(mr.id).await?, self.decision_records_for_mr(mr.id).await?),
            None => (Vec::new(), Vec::new()),
        };

        Ok(RationaleBundle { commit, decision_records, merge_request, mr_reviews, mr_decision_records, task_references })
    }

    async fn decision_records_for_commit(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<DecisionRecord>> {
        let rows: Vec<DecisionRecordRow> = sqlx::query_as(
            "SELECT id, repo_id, title, body, author_subject, commit_sha, mr_id, created_at \
             FROM decision_record WHERE repo_id = $1 AND commit_sha = $2 ORDER BY created_at",
        )
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to query decision records for a commit: {e}")))?;
        rows.into_iter().map(row_to_decision_record).collect()
    }

    async fn decision_records_for_mr(&self, mr_id: Uuid) -> Result<Vec<DecisionRecord>> {
        let rows: Vec<DecisionRecordRow> = sqlx::query_as(
            "SELECT id, repo_id, title, body, author_subject, commit_sha, mr_id, created_at \
             FROM decision_record WHERE mr_id = $1 ORDER BY created_at",
        )
        .bind(mr_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to query decision records for an MR: {e}")))?;
        rows.into_iter().map(row_to_decision_record).collect()
    }
}

/// SCIP's own encoding: `range` is 3 elements `[startLine, startChar,
/// endChar]` (single-line, end line inferred to equal start line) or 4
/// elements `[startLine, startChar, endLine, endChar]`. Anything else is
/// a malformed occurrence this crate skips rather than errors the whole
/// index over -- one bad occurrence in a real multi-thousand-occurrence
/// index shouldn't sink the rest.
fn normalize_range(range: &[i32]) -> Option<(i32, i32, i32, i32)> {
    match range {
        [start_line, start_char, end_char] => Some((*start_line, *start_char, *start_line, *end_char)),
        [start_line, start_char, end_line, end_char] => Some((*start_line, *start_char, *end_line, *end_char)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scip::types::{Document, Occurrence as ScipOccurrence, SymbolInformation};

    /// Same shape `crates/metadata`'s own read-model tests (e.g.
    /// `commit_index.rs::make_repo`) already use to satisfy
    /// `code_symbol_occurrence.repo_id`'s foreign key -- a local helper,
    /// not a `test_support` addition, since no other crate's tests need
    /// this yet.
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

    /// A tiny, real `scip::types::Index` built by hand via the crate's
    /// own generated types -- no `rust-analyzer` subprocess needed for
    /// this crate's own tests, the exact wire format a real run would
    /// produce either way (`Index::write_to_bytes`, the same protobuf
    /// serialization `rust-analyzer scip --output` itself uses).
    fn fixture_scip_bytes() -> Vec<u8> {
        let mut def_occ = ScipOccurrence::new();
        def_occ.range = vec![10, 7, 15];
        def_occ.symbol = "rust-analyzer cargo fixture 0.0.0 Widget#".to_string();
        def_occ.symbol_roles = SymbolRole::Definition as i32;

        let mut ref_occ = ScipOccurrence::new();
        ref_occ.range = vec![20, 4, 21, 9];
        ref_occ.symbol = "rust-analyzer cargo fixture 0.0.0 Widget#".to_string();
        ref_occ.symbol_roles = 0;

        let mut symbol_info = SymbolInformation::new();
        symbol_info.symbol = "rust-analyzer cargo fixture 0.0.0 Widget#".to_string();
        symbol_info.display_name = "Widget".to_string();

        let mut doc = Document::new();
        doc.relative_path = "src/lib.rs".to_string();
        doc.occurrences = vec![def_occ, ref_occ];
        doc.symbols = vec![symbol_info];

        let mut index = Index::new();
        index.documents = vec![doc];
        index.write_to_bytes().expect("a freshly built Index should always serialize")
    }

    #[tokio::test]
    async fn index_scip_bytes_stores_both_the_definition_and_the_reference() {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_id = make_repo(&pool).await;

        let stored = intel.index_scip_bytes(repo_id, "abc123", &fixture_scip_bytes()).await.unwrap();
        assert_eq!(stored, 2, "expected both the definition and the reference occurrence to be stored");

        let all = intel.find_occurrences(repo_id, "Widget", false).await.unwrap();
        assert_eq!(all.len(), 2, "the display_name ILIKE fallback should find both occurrences of the symbol it names");

        let defs_only = intel.find_occurrences(repo_id, "Widget", true).await.unwrap();
        assert_eq!(defs_only.len(), 1);
        assert!(defs_only[0].is_definition);
        assert_eq!(defs_only[0].start_line, 10);
        assert_eq!(defs_only[0].end_line, 10, "a 3-element range's end line must be inferred equal to the start line");

        let exact_symbol = intel.find_occurrences(repo_id, "rust-analyzer cargo fixture 0.0.0 Widget#", false).await.unwrap();
        assert_eq!(exact_symbol.len(), 2, "an exact SCIP symbol string should match both occurrences directly, no ILIKE needed");
    }

    /// The real DoD, proven adversarially: re-indexing the identical
    /// commit twice must leave identical state, not double the rows --
    /// found by deliberately calling `index_scip_bytes` twice with the
    /// same input and asserting the count doesn't grow, not just trusting
    /// the DELETE-then-INSERT shape by reading the code.
    #[tokio::test]
    async fn reindexing_the_same_commit_is_idempotent() {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_id = make_repo(&pool).await;

        intel.index_scip_bytes(repo_id, "abc123", &fixture_scip_bytes()).await.unwrap();
        intel.index_scip_bytes(repo_id, "abc123", &fixture_scip_bytes()).await.unwrap();

        let all = intel.find_occurrences(repo_id, "Widget", false).await.unwrap();
        assert_eq!(all.len(), 2, "re-indexing the same commit must not accumulate duplicate rows");
    }

    #[tokio::test]
    async fn occurrences_are_scoped_to_their_own_repo() {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_a = make_repo(&pool).await;
        let repo_b = make_repo(&pool).await;

        intel.index_scip_bytes(repo_a, "abc123", &fixture_scip_bytes()).await.unwrap();

        let in_b = intel.find_occurrences(repo_b, "Widget", false).await.unwrap();
        assert!(in_b.is_empty(), "an occurrence indexed for repo_a must never show up when querying repo_b");
    }

    mod rationale_graph {
        use super::*;
        use metadata::{
            MergeRequestRepository, MrReviewRepository, PostgresCommitIndexRepository, PostgresMergeRequestRepository, PostgresMrReviewRepository,
            PostgresTaskReferenceRepository, ReviewState, TaskReferenceRepository,
        };

        /// `merge_request`'s FKs need two real `repository` rows (target
        /// and source) -- the same shape `crates/metadata`'s own
        /// `merge_request.rs::make_two_repos` test helper uses.
        async fn make_two_repos(pool: &PgPool) -> (RepoId, RepoId) {
            (make_repo(pool).await, make_repo(pool).await)
        }

        fn graph(pool: PgPool) -> RationaleGraph {
            RationaleGraph::new(
                pool.clone(),
                Arc::new(PostgresCommitIndexRepository::new(pool.clone())),
                Arc::new(PostgresMergeRequestRepository::new(pool.clone())),
                Arc::new(PostgresMrReviewRepository::new(pool.clone())),
                Arc::new(PostgresTaskReferenceRepository::new(pool)),
            )
        }

        /// The adversarial case named in this module's own docs: an
        /// ordinary commit that was never any MR's merge commit gets a
        /// bundle with everything empty/`None`, not an error -- proven
        /// against a real `commit_index` row plus a real, unrelated
        /// decision record attached directly to the sha (the one part of
        /// the bundle that *doesn't* depend on the commit being a merge
        /// commit).
        #[tokio::test]
        async fn rationale_for_an_ordinary_commit_has_no_mr_but_keeps_its_own_decision_records() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let commit_index = PostgresCommitIndexRepository::new(pool.clone());
            let g = graph(pool.clone());

            let sha = Oid::new("e".repeat(40)).unwrap();
            commit_index
                .upsert_commits(
                    repo_id,
                    &[metadata::NewCommit {
                        sha: sha.clone(),
                        parents: vec![],
                        author_name: "Alice".to_string(),
                        author_email: "alice@example.com".to_string(),
                        author_time: chrono::Utc::now(),
                        committer_name: "Alice".to_string(),
                        committer_email: "alice@example.com".to_string(),
                        committer_time: chrono::Utc::now(),
                        message: "an ordinary, never-merged commit".to_string(),
                    }],
                )
                .await
                .unwrap();
            g.create_decision_record(Uuid::new_v4(), repo_id, "Why this shape", "because X", "alice", Some(&sha), None).await.unwrap();

            let bundle = g.rationale_for_commit(repo_id, &sha).await.unwrap();
            assert_eq!(bundle.commit.map(|c| c.sha), Some(sha));
            assert_eq!(bundle.decision_records.len(), 1);
            assert_eq!(bundle.decision_records[0].title, "Why this shape");
            assert_eq!(bundle.merge_request, None, "a commit that was never a merge commit must resolve no MR");
            assert!(bundle.mr_reviews.is_empty());
            assert!(bundle.mr_decision_records.is_empty());
        }

        /// The real, full traversal: a merge commit resolves its MR, the
        /// MR's own reviews, the MR's own decision record (distinct from
        /// the one attached directly to the commit sha), and the sha's
        /// task references -- every edge this graph promises, proven
        /// together in one real chain, not each in isolation.
        #[tokio::test]
        async fn rationale_for_a_merge_commit_resolves_the_full_chain() {
            let pool = test_support::ephemeral_db_pool().await;
            let (target, source) = make_two_repos(&pool).await;
            let mr_repo = PostgresMergeRequestRepository::new(pool.clone());
            let review_repo = PostgresMrReviewRepository::new(pool.clone());
            let task_repo = PostgresTaskReferenceRepository::new(pool.clone());
            let g = graph(pool.clone());

            let mr = mr_repo.create(Uuid::new_v4(), target, "main", source, "feature", "Add widget", "desc", "alice", false).await.unwrap();
            let merge_sha = Oid::new("f".repeat(40)).unwrap();
            mr_repo.merge_into(mr.id, merge_sha.clone()).await.unwrap();
            review_repo.submit_review(Uuid::new_v4(), mr.id, "bob", ReviewState::Approved).await.unwrap();
            task_repo.upsert_reference(Uuid::new_v4(), target, &merge_sha, "ACME-42", "acme").await.unwrap();
            g.create_decision_record(Uuid::new_v4(), target, "Commit-level rationale", "why this diff", "alice", Some(&merge_sha), None)
                .await
                .unwrap();
            g.create_decision_record(Uuid::new_v4(), target, "MR-level rationale", "why we approached it this way", "alice", None, Some(mr.id))
                .await
                .unwrap();

            let bundle = g.rationale_for_commit(target, &merge_sha).await.unwrap();
            assert_eq!(bundle.merge_request.map(|m| m.id), Some(mr.id), "a real merge commit must resolve the MR it came through");
            assert_eq!(bundle.mr_reviews.len(), 1);
            assert_eq!(bundle.mr_reviews[0].reviewer_subject, "bob");
            assert_eq!(bundle.decision_records.len(), 1, "only the sha-attached record, not the MR-attached one");
            assert_eq!(bundle.decision_records[0].title, "Commit-level rationale");
            assert_eq!(bundle.mr_decision_records.len(), 1, "only the MR-attached record, not the sha-attached one");
            assert_eq!(bundle.mr_decision_records[0].title, "MR-level rationale");
            assert_eq!(bundle.task_references.len(), 1);
            assert_eq!(bundle.task_references[0].reference_text, "ACME-42");
        }

        /// `create_decision_record` validates the same constraint the
        /// migration's own `CHECK` enforces, app-side, before ever
        /// touching Postgres -- a caller sees a clear
        /// `Error::InvalidInput`, not a raw constraint-violation string.
        #[tokio::test]
        async fn create_decision_record_rejects_neither_commit_sha_nor_mr_id() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let g = graph(pool);

            let err = g.create_decision_record(Uuid::new_v4(), repo_id, "orphan", "body", "alice", None, None).await.unwrap_err();
            assert!(matches!(err, Error::InvalidInput(_)));
        }
    }
}
