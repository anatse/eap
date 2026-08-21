//! File-content search index (NF-35, `new_features.md` §3.7 — "code
//! search over file content", `lib.rs`'s own doc names this the
//! deliberately deferred scope closed here). A second, independent
//! tantivy index from [`crate::CommitSearchIndex`] — its own struct,
//! schema, and on-disk directory rather than folded into the same
//! `Index`, since a commit and a file share no fields; matches
//! `CommitSearchIndex`'s own "plain struct, not a trait" precedent (one
//! real backend, `ARCHITECTURE.md` §11's tech-stack table never
//! considered an alternative).

use common::{Error, RepoId, Result};
use std::path::Path;
use std::sync::Mutex;
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, Schema, TantivyDocument, Value as _, STORED, STRING, TEXT};
use tantivy::{doc, Index, IndexWriter, Term};

/// A file's content as it goes *into* the index, at whatever commit the
/// indexer read it at. `blob_oid` is the git blob sha — a natural,
/// content-addressed identity for this document, stored for display/
/// debugging, not used as a dedupe key here (tantivy has no upsert;
/// `apps/server::code_search_indexer`'s own doc names the resulting
/// at-least-once/possible-duplicate tradeoff, the same one
/// `apps/server::search_indexer` already accepted for commits).
#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub repo_id: RepoId,
    pub path: String,
    pub blob_oid: String,
    pub content: String,
}

/// A single search result — a file plus tantivy's own relevance score
/// (BM25), highest first.
#[derive(Debug, Clone, PartialEq)]
pub struct FileHit {
    pub repo_id: RepoId,
    pub path: String,
    pub blob_oid: String,
    pub content: String,
    pub score: f32,
}

struct Fields {
    repo_id: Field,
    path: Field,
    blob_oid: Field,
    content: Field,
}

fn build_schema() -> (Schema, Fields) {
    let mut builder = Schema::builder();
    // STRING (untokenized): exact-match/display fields, never searched as
    // free text -- same split `CommitSearchIndex::build_schema` already
    // establishes between `repo_id`/`sha` and `message`/`author_name`.
    let repo_id = builder.add_text_field("repo_id", STRING | STORED);
    let path = builder.add_text_field("path", STRING | STORED);
    let blob_oid = builder.add_text_field("blob_oid", STRING | STORED);
    // TEXT (tokenized): the actual full-text-searchable field. Same
    // `RemoveLongFilter::limit(40)` caveat `CommitSearchIndex`'s own
    // schema doc names for `message` applies here too -- a single
    // 40+-character token (a minified identifier, a base64 blob) is
    // silently unmatchable. Accepted for the same reason: real source
    // code overwhelmingly tokenizes on real word boundaries.
    let content = builder.add_text_field("content", TEXT | STORED);
    let schema = builder.build();
    (schema, Fields { repo_id, path, blob_oid, content })
}

/// A real, on-disk (or in-RAM, for tests) tantivy index over file content
/// across every repository. Same "one writer behind a `Mutex`, one
/// `IndexReader`" split as `CommitSearchIndex` -- the only concurrent
/// writer is `apps/server::code_search_indexer`'s own single Kafka-
/// consumer loop plus its own one-shot cold-start backfill task, and the
/// lock makes "never two concurrent tantivy writers" a real guarantee
/// rather than an assumption about call-site discipline.
pub struct FileContentIndex {
    reader: tantivy::IndexReader,
    writer: Mutex<IndexWriter>,
    query_parser: QueryParser,
    fields: Fields,
}

impl FileContentIndex {
    /// Opens the index at `dir` if one already exists there, or creates a
    /// fresh one -- same restart-survival contract as
    /// `CommitSearchIndex::open_or_create`.
    pub fn open_or_create(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(Error::Io)?;
        let (schema, fields) = build_schema();
        let mmap_dir = tantivy::directory::MmapDirectory::open(dir)
            .map_err(|e| Error::Other(format!("failed to open the file-content search index directory {}: {e}", dir.display())))?;
        let index = Index::open_or_create(mmap_dir, schema)
            .map_err(|e| Error::Other(format!("failed to open/create the file-content search index: {e}")))?;
        Self::from_index(index, fields)
    }

    /// An in-memory index -- unit tests don't need real disk I/O.
    pub fn create_in_ram() -> Self {
        let (schema, fields) = build_schema();
        let index = Index::create_in_ram(schema);
        Self::from_index(index, fields).expect("an in-RAM index cannot fail to open")
    }

    fn from_index(index: Index, fields: Fields) -> Result<Self> {
        let writer: IndexWriter = index
            .writer(64 * 1024 * 1024)
            .map_err(|e| Error::Other(format!("failed to create the file-content search index writer: {e}")))?;
        let reader = index
            .reader()
            .map_err(|e| Error::Other(format!("failed to create the file-content search index reader: {e}")))?;
        let query_parser = QueryParser::for_index(&index, vec![fields.content]);
        Ok(Self { reader, writer: Mutex::new(writer), query_parser, fields })
    }

    /// Indexes a batch of files and makes them visible to subsequent
    /// [`Self::search`] calls.
    pub fn index_files(&self, files: &[IndexedFile]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for file in files {
            writer
                .add_document(doc!(
                    self.fields.repo_id => file.repo_id.to_string(),
                    self.fields.path => file.path.clone(),
                    self.fields.blob_oid => file.blob_oid.clone(),
                    self.fields.content => file.content.clone(),
                ))
                .map_err(|e| Error::Other(format!("failed to add a file to the search index: {e}")))?;
        }
        writer.commit().map_err(|e| Error::Other(format!("failed to commit the file-content search index: {e}")))?;
        // Explicit reload, not `ReloadPolicy::OnCommitWithDelay`'s own
        // background file-watch -- same reasoning as
        // `CommitSearchIndex::index_commits`'s identical call: no real
        // filesystem events fire for an in-RAM directory at all, and even
        // on disk this avoids the watch's own latency.
        self.reader.reload().map_err(|e| Error::Other(format!("failed to reload the file-content search index reader: {e}")))?;
        Ok(())
    }

    /// Full-text search over `content`, optionally scoped to one
    /// repository -- identical shape to `CommitSearchIndex::search`.
    pub fn search(&self, query: &str, repo_id: Option<RepoId>, limit: usize) -> Result<Vec<FileHit>> {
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
            let doc: TantivyDocument = searcher.doc(addr).map_err(|e| Error::Other(format!("failed to fetch a search result document: {e}")))?;
            hits.push(self.doc_to_hit(&doc, score)?);
        }
        Ok(hits)
    }

    fn doc_to_hit(&self, doc: &TantivyDocument, score: f32) -> Result<FileHit> {
        let text = |field: Field| -> Result<String> {
            doc.get_first(field)
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| Error::Other("search result document is missing a required field".to_string()))
        };
        let repo_uuid: uuid::Uuid =
            text(self.fields.repo_id)?.parse().map_err(|e| Error::Other(format!("stored repo_id is not a valid UUID: {e}")))?;
        Ok(FileHit { repo_id: RepoId::new(repo_uuid), path: text(self.fields.path)?, blob_oid: text(self.fields.blob_oid)?, content: text(self.fields.content)?, score })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(repo_id: RepoId, path: &str, blob_oid: &str, content: &str) -> IndexedFile {
        IndexedFile { repo_id, path: path.to_string(), blob_oid: blob_oid.to_string(), content: content.to_string() }
    }

    /// The fixture-query relevance suite, same discipline as
    /// `CommitSearchIndex`'s own: every assertion checks the *exact* set
    /// of paths returned, not just non-emptiness -- a suite that only
    /// checks "got at least one hit" wouldn't catch the repo-scope filter
    /// silently leaking cross-repo results.
    #[test]
    fn fixture_query_relevance_suite_returns_the_exact_expected_result_sets() {
        let repo_a = RepoId::generate();
        let repo_b = RepoId::generate();
        let index = FileContentIndex::create_in_ram();

        index
            .index_files(&[
                file(repo_a, "src/auth.rs", "a1", "fn authenticate(user: &str) -> bool { validate_token(user) }"),
                file(repo_a, "src/main.rs", "a2", "fn main() { println!(\"hello\"); }"),
                file(repo_a, "README.md", "a3", "# Project\nsee LICENSE"),
                file(repo_b, "src/auth.py", "b1", "def authenticate(user): return validate_token(user)"),
                file(repo_b, "src/util.py", "b2", "def helper(): pass"),
            ])
            .unwrap();

        let paths = |hits: &[FileHit]| -> std::collections::BTreeSet<String> { hits.iter().map(|h| h.path.clone()).collect() };

        // Unscoped query matches the same identifier across both repos'
        // own languages.
        let hits = index.search("authenticate", None, 10).unwrap();
        assert_eq!(paths(&hits), ["src/auth.rs", "src/auth.py"].map(String::from).into_iter().collect(), "unscoped query result set");

        // The same query, scoped to repo_a, must exclude repo_b's match.
        let hits = index.search("authenticate", Some(repo_a), 10).unwrap();
        assert_eq!(paths(&hits), ["src/auth.rs"].map(String::from).into_iter().collect(), "repo-scoped query must not leak cross-repo hits");

        // A query matching nothing must return zero hits, not an error.
        let hits = index.search("nonexistent_symbol_xyz", None, 10).unwrap();
        assert!(hits.is_empty(), "a query with no real match must return zero hits, got {hits:?}");

        // Every field on a hit round-trips exactly.
        let hits = index.search("validate_token", Some(repo_a), 10).unwrap();
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.repo_id, repo_a);
        assert_eq!(hit.path, "src/auth.rs");
        assert_eq!(hit.blob_oid, "a1");
        assert_eq!(hit.content, "fn authenticate(user: &str) -> bool { validate_token(user) }");
    }

    #[test]
    fn an_index_persists_across_a_reopen_of_the_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = RepoId::generate();

        {
            let index = FileContentIndex::open_or_create(dir.path()).unwrap();
            index.index_files(&[file(repo, "a.rs", "p1", "fn persisted_marker() {}")]).unwrap();
        }

        let reopened = FileContentIndex::open_or_create(dir.path()).unwrap();
        let hits = reopened.search("persisted_marker", None, 10).unwrap();
        assert_eq!(hits.len(), 1, "a reopened index must still contain what was committed before the process \"restarted\"");
        assert_eq!(hits[0].blob_oid, "p1");
    }

    #[test]
    fn indexing_zero_files_is_a_harmless_no_op() {
        let index = FileContentIndex::create_in_ram();
        index.index_files(&[]).unwrap();
        assert!(index.search("anything", None, 10).unwrap().is_empty());
    }
}
