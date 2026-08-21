//! Commit search index (P3-5, `ARCHITECTURE.md` §3/§7/§11 — "search/
//! # tantivy-backed indexing and query", "Container(search, ... Rust,
//! tantivy, Code, issue, and commit search index)"). Not one of P1-1's
//! five upfront-extracted trait crates (`GitBackend`, `RepositoryStorage`,
//! `MetadataRepository`, `IdentityProvider`, `SecretStore`) — but
//! `ARCHITECTURE.md` §7's own workspace layout already names `search/` as
//! a first-class crate ("promoted ... since §4 depends on [it] directly"),
//! so it gets one here rather than an `apps/server` module, the same
//! "check the actual criterion, don't apply the five-crate test
//! mechanically" call this task's own DoD line leaves open ("own crate or
//! `apps/server` module, decide when reached").
//!
//! **No trait, one real backend.** Unlike the five target crates (each
//! genuinely swappable — a different `IdentityProvider`, a different
//! `SecretStore`), `ARCHITECTURE.md` §11's own tech-stack table just
//! *picks* tantivy for full-text search, no alternative considered or
//! left open. A trait with one implementation is exactly the premature
//! abstraction this project's own discipline avoids (same reasoning
//! `apps/server::backup`/`gc` stayed concrete rather than growing a
//! trait) — [`CommitSearchIndex`] is a plain struct.
//!
//! **This module: commit metadata, not file/blob content.** P2-6's own
//! `commit_index` read-model — the data this crate's caller
//! (`apps/server::search_indexer`) walks via `GitBackend::commit_log`,
//! the same call `apps/server::indexer` already makes for the identical
//! `RepositoryUpdated` event — carries `sha`/`message`/`author`/
//! `committer`/timestamps, never diffs or file contents (see that
//! module's own doc: "`COMMIT` is a read-model ... so search ... [has]
//! something to join against without opening packfiles"). File/blob
//! content ("code search," the other half of §3's "Code, issue, and
//! commit search index" line) is [`file_content_index::FileContentIndex`]
//! — NF-35, its own module rather than folded in here, since a commit and
//! a file share no schema fields.

mod file_content_index;
pub use file_content_index::{FileContentIndex, FileHit, IndexedFile};

use common::{Error, RepoId, Result};
use std::path::Path;
use std::sync::Mutex;
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, Schema, TantivyDocument, Value as _, FAST, INDEXED, STORED, STRING, TEXT};
use tantivy::{doc, Index, IndexWriter, Term};

/// A commit as it goes *into* the index — exactly the fields
/// `metadata::commit_index::NewCommit`/`IndexedCommit` already carry
/// (P2-6), plus the owning `repo_id` (the search index spans every
/// repository, unlike `commit_index`'s per-repo table rows).
#[derive(Debug, Clone)]
pub struct IndexedCommit {
    pub repo_id: RepoId,
    pub sha: String,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub author_time: chrono::DateTime<chrono::Utc>,
}

/// A single search result — a commit plus tantivy's own relevance score
/// (BM25, tantivy's default), highest first.
#[derive(Debug, Clone, PartialEq)]
pub struct CommitHit {
    pub repo_id: RepoId,
    pub sha: String,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub score: f32,
}

struct Fields {
    repo_id: Field,
    sha: Field,
    message: Field,
    author_name: Field,
    author_email: Field,
    author_time: Field,
}

fn build_schema() -> (Schema, Fields) {
    let mut builder = Schema::builder();
    // STRING (untokenized): exact-match fields — a repo_id/sha is never
    // searched as free text, only filtered/looked up by exact value.
    let repo_id = builder.add_text_field("repo_id", STRING | STORED);
    let sha = builder.add_text_field("sha", STRING | STORED);
    // TEXT (tokenized): the actual full-text-searchable fields. `TEXT`'s
    // default ("default") tokenizer applies `RemoveLongFilter::limit(40)`
    // — any single token of 40+ characters (e.g. a full commit sha, or a
    // long identifier with no word breaks) is silently dropped from the
    // index and never matchable. Never assumed — found the hard way by a
    // caller's own 40+-char test fixture term returning zero hits.
    let message = builder.add_text_field("message", TEXT | STORED);
    let author_name = builder.add_text_field("author_name", TEXT | STORED);
    let author_email = builder.add_text_field("author_email", STRING | STORED);
    let author_time = builder.add_i64_field("author_time", STORED | FAST | INDEXED);
    let schema = builder.build();
    (schema, Fields { repo_id, sha, message, author_name, author_email, author_time })
}

/// A real, on-disk (or in-RAM, for tests) tantivy index over commit
/// metadata across every repository. One writer (behind a `Mutex` — the
/// only concurrent caller is `apps/server::search_indexer`'s own single
/// Kafka-consumer loop, but the lock makes that a real guarantee, not an
/// assumption) plus one `IndexReader`, tantivy's own standard "one
/// writer, many readers" split: `reader.searcher()` is cheap and safe to
/// call concurrently with an in-flight write, always seeing the
/// last-committed state (tantivy's default `ReloadPolicy::OnCommitWithDelay`
/// keeps it current after every `commit()`).
pub struct CommitSearchIndex {
    reader: tantivy::IndexReader,
    writer: Mutex<IndexWriter>,
    query_parser: QueryParser,
    fields: Fields,
    schema: Schema,
}

impl CommitSearchIndex {
    /// Opens the index at `dir` if one already exists there, or creates a
    /// fresh one — the real "index freshness lag" test and a real
    /// deployment both need this to survive a process restart without
    /// losing everything indexed so far.
    pub fn open_or_create(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(Error::Io)?;
        let (schema, fields) = build_schema();
        let mmap_dir = tantivy::directory::MmapDirectory::open(dir)
            .map_err(|e| Error::Other(format!("failed to open search index directory {}: {e}", dir.display())))?;
        let index = Index::open_or_create(mmap_dir, schema.clone())
            .map_err(|e| Error::Other(format!("failed to open/create the search index: {e}")))?;
        Self::from_index(index, schema, fields)
    }

    /// An in-memory index — fixture-query relevance tests and the
    /// benchmark's own calibration runs don't need real disk I/O.
    pub fn create_in_ram() -> Self {
        let (schema, fields) = build_schema();
        let index = Index::create_in_ram(schema.clone());
        Self::from_index(index, schema, fields).expect("an in-RAM index cannot fail to open")
    }

    fn from_index(index: Index, schema: Schema, fields: Fields) -> Result<Self> {
        let writer: IndexWriter = index
            .writer(64 * 1024 * 1024)
            .map_err(|e| Error::Other(format!("failed to create the search index writer: {e}")))?;
        let reader = index
            .reader()
            .map_err(|e| Error::Other(format!("failed to create the search index reader: {e}")))?;
        let query_parser = QueryParser::for_index(&index, vec![fields.message, fields.author_name]);
        Ok(Self { reader, writer: Mutex::new(writer), query_parser, fields, schema })
    }

    /// Indexes a batch of commits and makes them visible to subsequent
    /// [`Self::search`] calls. `sha` is the natural idempotency key (a sha
    /// is a content hash — replaying the same commit through this method
    /// twice just re-adds an identical document; tantivy doesn't dedupe on
    /// insert, so a caller that re-delivers the same commit will see it
    /// twice in results — `apps/server::search_indexer`'s own doc explains
    /// why that's an acceptable, bounded cost here rather than a real
    /// correctness bug).
    pub fn index_commits(&self, commits: &[IndexedCommit]) -> Result<()> {
        if commits.is_empty() {
            return Ok(());
        }
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for commit in commits {
            writer
                .add_document(doc!(
                    self.fields.repo_id => commit.repo_id.to_string(),
                    self.fields.sha => commit.sha.clone(),
                    self.fields.message => commit.message.clone(),
                    self.fields.author_name => commit.author_name.clone(),
                    self.fields.author_email => commit.author_email.clone(),
                    self.fields.author_time => commit.author_time.timestamp(),
                ))
                .map_err(|e| Error::Other(format!("failed to add a commit to the search index: {e}")))?;
        }
        writer.commit().map_err(|e| Error::Other(format!("failed to commit the search index: {e}")))?;
        // Explicit reload rather than relying on `ReloadPolicy::OnCommitWithDelay`'s
        // own background file-watch: that watch never fires at all for an
        // in-RAM directory (no real filesystem events to watch), and even
        // for a real on-disk index it adds latency this crate's own
        // "index freshness lag" contract shouldn't have to absorb. Cheap:
        // `reload()` just re-opens the just-written segment metadata.
        self.reader.reload().map_err(|e| Error::Other(format!("failed to reload the search index reader: {e}")))?;
        Ok(())
    }

    /// NF-37: deletes every document for `repo_id` -- the real gap this
    /// crate's own module doc used to name ("no delete-by-repo method at
    /// all"), closed now that a repository can actually be deleted.
    /// `delete_term` matches tantivy's own exact-match semantics for a
    /// `STRING` field (no tokenization to worry about, unlike `message`),
    /// so this can never delete a different repository's documents by
    /// partial match. A repository with zero indexed commits (never
    /// pushed to, or created and deleted before its first push landed) is
    /// a harmless no-op -- `delete_term` on a term matching nothing is not
    /// an error.
    pub fn delete_repo(&self, repo_id: RepoId) -> Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        writer.delete_term(Term::from_field_text(self.fields.repo_id, &repo_id.to_string()));
        writer.commit().map_err(|e| Error::Other(format!("failed to commit the search index after a delete: {e}")))?;
        self.reader.reload().map_err(|e| Error::Other(format!("failed to reload the search index reader: {e}")))?;
        Ok(())
    }

    /// Full-text search over `message`/`author_name`, optionally scoped to
    /// one repository (a hard `TermQuery` filter, `Occur::Must`-combined
    /// with the parsed text query — proven correct against a real
    /// multi-repo index by this crate's own fixture-query suite).
    pub fn search(&self, query: &str, repo_id: Option<RepoId>, limit: usize) -> Result<Vec<CommitHit>> {
        let text_query =
            self.query_parser.parse_query(query).map_err(|e| Error::InvalidInput(format!("invalid search query {query:?}: {e}")))?;
        let query: Box<dyn Query> = match repo_id {
            Some(repo_id) => {
                let filter = TermQuery::new(Term::from_field_text(self.fields.repo_id, &repo_id.to_string()), IndexRecordOption::Basic);
                Box::new(BooleanQuery::new(vec![(Occur::Must, text_query), (Occur::Must, Box::new(filter))]))
            }
            None => text_query,
        };

        let searcher = self.reader.searcher();
        let top_docs = searcher
            .search(&query, &TopDocs::with_limit(limit).order_by_score())
            .map_err(|e| Error::Other(format!("search failed: {e}")))?;

        let mut hits = Vec::with_capacity(top_docs.len());
        for (score, addr) in top_docs {
            let doc: TantivyDocument =
                searcher.doc(addr).map_err(|e| Error::Other(format!("failed to fetch a search result document: {e}")))?;
            hits.push(self.doc_to_hit(&doc, score)?);
        }
        Ok(hits)
    }

    fn doc_to_hit(&self, doc: &TantivyDocument, score: f32) -> Result<CommitHit> {
        let text = |field: Field| -> Result<String> {
            doc.get_first(field)
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| Error::Other("search result document is missing a required field".to_string()))
        };
        let repo_uuid: uuid::Uuid =
            text(self.fields.repo_id)?.parse().map_err(|e| Error::Other(format!("stored repo_id is not a valid UUID: {e}")))?;
        let author_time_secs = doc
            .get_first(self.fields.author_time)
            .and_then(|v| v.as_i64())
            .ok_or_else(|| Error::Other("search result document is missing author_time".to_string()))?;
        let author_time = chrono::DateTime::from_timestamp(author_time_secs, 0)
            .ok_or_else(|| Error::Other("stored author_time is not a valid timestamp".to_string()))?;

        Ok(CommitHit {
            repo_id: RepoId::new(repo_uuid),
            sha: text(self.fields.sha)?,
            message: text(self.fields.message)?,
            author_name: text(self.fields.author_name)?,
            author_email: text(self.fields.author_email)?,
            author_time,
            score,
        })
    }

    /// The schema, for a caller (the benchmark) that wants to report
    /// on-disk index size per field or similar diagnostics without this
    /// crate growing a bespoke reporting API.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(repo_id: RepoId, sha: &str, message: &str, author_name: &str, author_email: &str, secs: i64) -> IndexedCommit {
        IndexedCommit {
            repo_id,
            sha: sha.to_string(),
            message: message.to_string(),
            author_name: author_name.to_string(),
            author_email: author_email.to_string(),
            author_time: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
        }
    }

    /// **The fixture-query relevance suite** (P3-5's own DoD: "real
    /// queries against a real indexed corpus, expected result sets").
    /// Not a huge corpus — a small, hand-picked set of commits across two
    /// repositories, chosen so each query below has one unambiguous,
    /// exactly-known expected result set. Every assertion checks the
    /// *exact* set of shas returned, not just "at least one hit" — a
    /// relevance suite that only checks non-emptiness wouldn't catch a
    /// real regression (e.g. the repo-scope filter silently leaking
    /// cross-repo results).
    #[test]
    fn fixture_query_relevance_suite_returns_the_exact_expected_result_sets() {
        let repo_a = RepoId::generate();
        let repo_b = RepoId::generate();
        let index = CommitSearchIndex::create_in_ram();

        index
            .index_commits(&[
                commit(repo_a, "a1", "fix login bug for OAuth flow", "Alice Smith", "alice@example.com", 1_000),
                commit(repo_a, "a2", "add search index scaffolding", "Alice Smith", "alice@example.com", 2_000),
                commit(repo_a, "a3", "typo fix in README", "Carol White", "carol@example.com", 3_000),
                commit(repo_b, "b1", "fix login bug for SSO flow", "Bob Jones", "bob@example.com", 4_000),
                commit(repo_b, "b2", "bump dependency versions", "Bob Jones", "bob@example.com", 5_000),
            ])
            .unwrap();

        let shas = |hits: &[CommitHit]| -> std::collections::BTreeSet<String> { hits.iter().map(|h| h.sha.clone()).collect() };

        // Unscoped full-text query matches both repos' "login bug" fixes.
        let hits = index.search("login bug", None, 10).unwrap();
        assert_eq!(shas(&hits), ["a1", "b1"].map(String::from).into_iter().collect(), "unscoped query result set");

        // The same query, scoped to repo_a, must exclude repo_b's match.
        let hits = index.search("login bug", Some(repo_a), 10).unwrap();
        assert_eq!(shas(&hits), ["a1"].map(String::from).into_iter().collect(), "repo-scoped query must not leak cross-repo hits");

        // A query matching an author name, not the message.
        let hits = index.search("Alice", None, 10).unwrap();
        assert_eq!(shas(&hits), ["a1", "a2"].map(String::from).into_iter().collect(), "author-name query result set");

        // A query matching nothing must return zero hits, not an error or
        // a spurious low-relevance match.
        let hits = index.search("nonexistent-term-xyz", None, 10).unwrap();
        assert!(hits.is_empty(), "a query with no real match must return zero hits, got {hits:?}");

        // `limit` is honoured: three commits mention "fix", limit=1 must
        // return exactly the single highest-scoring one, not all three.
        let hits = index.search("fix", None, 1).unwrap();
        assert_eq!(hits.len(), 1, "limit must cap the result count");

        // Every field on a hit round-trips exactly, not just the sha.
        let hits = index.search("OAuth", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.repo_id, repo_a);
        assert_eq!(hit.sha, "a1");
        assert_eq!(hit.message, "fix login bug for OAuth flow");
        assert_eq!(hit.author_name, "Alice Smith");
        assert_eq!(hit.author_email, "alice@example.com");
        assert_eq!(hit.author_time.timestamp(), 1_000);
    }

    #[test]
    fn results_are_ordered_by_relevance_score_descending() {
        let repo = RepoId::generate();
        let index = CommitSearchIndex::create_in_ram();
        index
            .index_commits(&[
                commit(repo, "s1", "fix", "A", "a@example.com", 1),
                commit(repo, "s2", "fix fix fix the fix", "A", "a@example.com", 2),
            ])
            .unwrap();

        let hits = index.search("fix", None, 10).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits[0].score >= hits[1].score, "results must be sorted by descending relevance score");
        assert_eq!(hits[0].sha, "s2", "the commit mentioning the term more often should score higher");
    }

    #[test]
    fn an_index_persists_across_a_reopen_of_the_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = RepoId::generate();

        {
            let index = CommitSearchIndex::open_or_create(dir.path()).unwrap();
            index.index_commits(&[commit(repo, "p1", "persisted commit", "A", "a@example.com", 1)]).unwrap();
        }

        let reopened = CommitSearchIndex::open_or_create(dir.path()).unwrap();
        let hits = reopened.search("persisted", None, 10).unwrap();
        assert_eq!(hits.len(), 1, "a reopened index must still contain what was committed before the process \"restarted\"");
        assert_eq!(hits[0].sha, "p1");
    }

    #[test]
    fn indexing_zero_commits_is_a_harmless_no_op() {
        let index = CommitSearchIndex::create_in_ram();
        index.index_commits(&[]).unwrap();
        assert!(index.search("anything", None, 10).unwrap().is_empty());
    }

    /// NF-37: `delete_repo` removes exactly that repository's own
    /// documents -- a sibling repo's identically-worded commit must
    /// survive untouched, the same "exact match, not a partial one"
    /// property `delete_term` on a `STRING` field is supposed to give.
    #[test]
    fn delete_repo_removes_only_that_repositorys_own_documents() {
        let repo_a = RepoId::generate();
        let repo_b = RepoId::generate();
        let index = CommitSearchIndex::create_in_ram();
        index
            .index_commits(&[
                commit(repo_a, "a1", "fix the real bug", "A", "a@example.com", 1),
                commit(repo_b, "b1", "fix the real bug", "B", "b@example.com", 2),
            ])
            .unwrap();
        assert_eq!(index.search("real bug", None, 10).unwrap().len(), 2);

        index.delete_repo(repo_a).unwrap();

        let remaining = index.search("real bug", None, 10).unwrap();
        assert_eq!(remaining.len(), 1, "only repo_a's document should be gone, got {remaining:?}");
        assert_eq!(remaining[0].repo_id, repo_b, "repo_b's own commit must survive untouched");
    }

    #[test]
    fn deleting_a_repo_with_nothing_indexed_is_a_harmless_no_op() {
        let index = CommitSearchIndex::create_in_ram();
        index.delete_repo(RepoId::generate()).unwrap();
    }
}
