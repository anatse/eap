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
use tantivy::snippet::SnippetGenerator;
use tantivy::{doc, Index, IndexWriter, Term};

/// How much surrounding context a highlighted snippet carries — tantivy's
/// own default (150) trims mid-identifier more often than not on real
/// source lines; a little more room reads better for code.
const SNIPPET_MAX_CHARS: usize = 220;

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
///
/// **`snippet`/`highlighted_ranges`, not pre-rendered HTML.** A caller
/// wanting to show *where* the query matched (real user request: "in the
/// list of found files, highlight the matches, if possible") needs more
/// than the raw match location -- it needs a short, readable excerpt
/// around it, since `content` can be an entire file. `snippet` is that
/// excerpt (tantivy's own `SnippetGenerator`, which picks the highest-
/// scoring window of real text, not just the first N characters);
/// `highlighted_ranges` are byte offsets *into `snippet`* (not `content`)
/// marking each matched term. Deliberately not tantivy's own `to_html()`
/// (which would return a pre-built `<mark>`-wrapped HTML string): this
/// codebase's own established posture for untrusted repo content
/// (`new_features.md` §3.11: "don't let repo content run in the app's
/// own DOM/CSS/JS context") is to never hand a raw HTML string to
/// `dangerouslySetInnerHTML` — the caller builds its own highlight
/// markup (e.g. React `<mark>` elements) directly from the plain text and
/// these ranges, so no HTML string ever needs to be trusted at all.
#[derive(Debug, Clone, PartialEq)]
pub struct FileHit {
    pub repo_id: RepoId,
    pub path: String,
    pub blob_oid: String,
    pub content: String,
    pub snippet: String,
    pub highlighted_ranges: Vec<(usize, usize)>,
    pub score: f32,
}

/// How many times the window of candidates may grow, relative to the requested page, while copies of
/// one (repo, path, blob) are dropped from it. Bounds the cost of a query on an index full of copies.
const MAX_COPY_FACTOR: usize = 64;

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

    /// Returns whether this persistent index has any committed documents.
    ///
    /// A cold-start replay is only needed when the node has no file-content
    /// index yet. Replaying every repository into an existing Tantivy index
    /// on every restart is not idempotent: this index intentionally stores
    /// historical blob revisions, so the same tree would be appended again,
    /// growing the index and creating an unbounded merge backlog.
    pub fn is_empty(&self) -> bool {
        self.reader.searcher().num_docs() == 0
    }

    /// Whether this index already has at least one document for `repo_id`
    /// specifically — the per-repository counterpart to [`Self::is_empty`].
    ///
    /// `openspec/changes/backfill-resource-budget-at-scale` task 5.3: the
    /// whole-index `is_empty` check above is coarser than the real
    /// question `code_search_indexer::backfill_all_repositories` needs
    /// answered. Once *any* repository has been backfilled, `is_empty()`
    /// goes false forever, and the caller's own whole-sweep bail-out then
    /// treats every repository as covered — including one created (or
    /// git-imported with pre-existing history) afterward, whose own
    /// `RepositoryUpdated` push was never delivered to this consumer
    /// group. That repository's content then never gets indexed by any
    /// future restart, only by its own future live pushes. This answers
    /// the question per repository instead, so a cold-start sweep can
    /// skip only the repositories it has actually already covered.
    ///
    /// Cheap by construction: [`tantivy::Searcher::doc_freq`] is a
    /// term-dictionary lookup, not a query execution — it does not
    /// materialize, score, or rank any document, so calling this once per
    /// repository on every restart costs nothing close to a real search.
    pub fn has_repo(&self, repo_id: RepoId) -> Result<bool> {
        let term = Term::from_field_text(self.fields.repo_id, &repo_id.to_string());
        let freq = self
            .reader
            .searcher()
            .doc_freq(&term)
            .map_err(|e| Error::Other(format!("failed to check repository coverage in the file-content search index: {e}")))?;
        Ok(freq > 0)
    }

    /// Indexes a batch of files and makes them visible to subsequent
    /// [`Self::search`] calls. Takes `files` by value, not `&[IndexedFile]`
    /// — `code_search_indexer`'s own real caller already builds each batch
    /// fresh and has no further use for it afterward, so this can move
    /// each file's fields into its tantivy `Document` instead of cloning
    /// them a second time on top of whatever the caller already holds (a
    /// real, measured contributor to the client-reported OOM blocker
    /// investigated in `tasks/impr_and_errors.md`).
pub fn index_files(&self, files: Vec<IndexedFile>) -> Result<()> {
        // The same blob of the same path is one document. Every push that touches a file indexes it
        // again (a new branch is diffed against nothing and indexes the whole tree), and each time
        // used to add another copy, so a search listed one place of one file many times. A *new*
        // blob of a path is still a new document: the index keeps historical revisions on purpose.
        let mut seen = std::collections::HashSet::new();
        let mut fresh = Vec::with_capacity(files.len());
        for file in files {
            if !seen.insert((file.repo_id, file.path.clone(), file.blob_oid.clone())) {
                continue; // repeated inside this batch
            }
            if self.has_blob(file.repo_id, &file.path, &file.blob_oid)? {
                continue; // already indexed by an earlier call
            }
            fresh.push(file);
        }
        // Nothing new: no commit and no reader reload either, so a repeated push costs a few lookups.
        self.add_and_commit(fresh)
    }

    /// Whether the committed index holds a document for exactly this (repository, path, blob).
    fn has_blob(&self, repo_id: RepoId, path: &str, blob_oid: &str) -> Result<bool> {
        let term = |field: Field, value: &str| -> Box<dyn Query> { Box::new(TermQuery::new(Term::from_field_text(field, value), IndexRecordOption::Basic)) };
        let query = BooleanQuery::new(vec![
            (Occur::Must, term(self.fields.repo_id, &repo_id.to_string())),
            (Occur::Must, term(self.fields.path, path)),
            (Occur::Must, term(self.fields.blob_oid, blob_oid)),
        ]);
        let count = self
            .reader
            .searcher()
            .search(&query, &tantivy::collector::Count)
            .map_err(|e| Error::Other(format!("failed to check whether a blob is already indexed: {e}")))?;
        Ok(count > 0)
    }

        fn add_and_commit(&self, files: Vec<IndexedFile>) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for file in files {
            writer
                .add_document(doc!(
                    self.fields.repo_id => file.repo_id.to_string(),
                    self.fields.path => file.path,
                    self.fields.blob_oid => file.blob_oid,
                    self.fields.content => file.content,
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


    /// What `index_files` did before copies were skipped: used by a test to put copies, as an
    /// older build left them, into an index.
    #[cfg(test)]
    fn add_files_without_check(&self, files: Vec<IndexedFile>) -> Result<()> {
        self.add_and_commit(files)
    }

    /// NF-37: `CommitSearchIndex::delete_repo`'s sibling -- see that
    /// method's own doc for the exact-match/no-op-on-nothing-indexed
    /// reasoning, identical here.
    pub fn delete_repo(&self, repo_id: RepoId) -> Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        writer.delete_term(Term::from_field_text(self.fields.repo_id, &repo_id.to_string()));
        writer.commit().map_err(|e| Error::Other(format!("failed to commit the file-content search index after a delete: {e}")))?;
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
        // Built once per query, reused per hit below -- `create` extracts
        // the query's own real terms (correctly ignoring the `repo_id`
        // filter term above: it only keeps terms on `self.fields.content`)
        // and their real corpus document frequencies, both of which
        // `snippet_from_doc` needs to pick the highest-scoring window of
        // real text, not just the first N characters.
        let mut snippet_generator = SnippetGenerator::create(&searcher, query.as_ref(), self.fields.content)
            .map_err(|e| Error::Other(format!("failed to build a snippet generator: {e}")))?;
        snippet_generator.set_max_num_chars(SNIPPET_MAX_CHARS);

        // An index written by an older build can hold several copies of one (repo, path, blob). They
        // are listed once, the best-scoring copy first, and they must not eat the page: when copies
        // are dropped and the index has more documents, a larger window is read until `limit`
        // distinct files are found or the window reaches its cap.
        let mut fetch = limit;
        loop {
            let top_docs = searcher
                .search(&query, &TopDocs::with_limit(fetch).order_by_score())
                .map_err(|e| Error::Other(format!("search failed: {e}")))?;
            let window_was_full = top_docs.len() == fetch;

            let mut seen = std::collections::HashSet::new();
            let mut hits = Vec::with_capacity(limit.min(top_docs.len()));
            for (score, addr) in top_docs {
                let doc: TantivyDocument = searcher.doc(addr).map_err(|e| Error::Other(format!("failed to fetch a search result document: {e}")))?;
                let snippet = snippet_generator.snippet_from_doc(&doc);
                let hit = self.doc_to_hit(&doc, score, snippet)?;
                if seen.insert((hit.repo_id, hit.path.clone(), hit.blob_oid.clone())) {
                    hits.push(hit);
                    if hits.len() == limit {
                        break;
                    }
                }
            }
            if hits.len() == limit || !window_was_full || fetch >= limit.saturating_mul(MAX_COPY_FACTOR) {
                return Ok(hits);
            }
            fetch = fetch.saturating_mul(2);
        }
    }

    fn doc_to_hit(&self, doc: &TantivyDocument, score: f32, snippet: tantivy::snippet::Snippet) -> Result<FileHit> {
        let text = |field: Field| -> Result<String> {
            doc.get_first(field)
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| Error::Other("search result document is missing a required field".to_string()))
        };
        let repo_uuid: uuid::Uuid =
            text(self.fields.repo_id)?.parse().map_err(|e| Error::Other(format!("stored repo_id is not a valid UUID: {e}")))?;
        let highlighted_ranges = snippet.highlighted().iter().map(|r| (r.start, r.end)).collect();
        Ok(FileHit {
            repo_id: RepoId::new(repo_uuid),
            path: text(self.fields.path)?,
            blob_oid: text(self.fields.blob_oid)?,
            content: text(self.fields.content)?,
            snippet: snippet.fragment().to_string(),
            highlighted_ranges,
            score,
        })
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
            .index_files(vec![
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
    fn persistent_backfill_guard_tracks_committed_documents() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        assert!(index.is_empty());
        index
            .index_files(vec![file(repo, "src/lib.rs", "blob-1", "fn authenticate() {}")])
            .unwrap();
        assert!(!index.is_empty());
    }

    /// Task 5.3's own fix: `has_repo` answers per repository, not for the
    /// whole index -- a sibling repository's documents must not make an
    /// untouched repository read as covered.
    #[test]
    fn has_repo_is_scoped_to_one_repository_not_the_whole_index() {
        let repo_a = RepoId::generate();
        let repo_b = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        assert!(!index.has_repo(repo_a).unwrap(), "an empty index must not report any repository as covered");
        assert!(!index.has_repo(repo_b).unwrap());

        index.index_files(vec![file(repo_a, "a.rs", "a1", "fn marker() {}")]).unwrap();
        assert!(index.has_repo(repo_a).unwrap(), "repo_a now has a document indexed");
        assert!(!index.has_repo(repo_b).unwrap(), "repo_b must still read as uncovered -- the whole index is non-empty, but repo_b has nothing in it");
    }

    /// Deleting a repository's documents must make it read as uncovered
    /// again -- `has_repo` reflects live state, not a one-way latch.
    #[test]
    fn has_repo_goes_false_again_after_delete_repo() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        index.index_files(vec![file(repo, "a.rs", "a1", "fn marker() {}")]).unwrap();
        assert!(index.has_repo(repo).unwrap());

        index.delete_repo(repo).unwrap();
        assert!(!index.has_repo(repo).unwrap(), "a repository with all its documents deleted must read as uncovered again");
    }

    #[test]
    fn an_index_persists_across_a_reopen_of_the_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = RepoId::generate();

        {
            let index = FileContentIndex::open_or_create(dir.path()).unwrap();
            index.index_files(vec![file(repo, "a.rs", "p1", "fn persisted_marker() {}")]).unwrap();
        }

        let reopened = FileContentIndex::open_or_create(dir.path()).unwrap();
        let hits = reopened.search("persisted_marker", None, 10).unwrap();
        assert_eq!(hits.len(), 1, "a reopened index must still contain what was committed before the process \"restarted\"");
        assert_eq!(hits[0].blob_oid, "p1");
    }

    #[test]
    fn indexing_zero_files_is_a_harmless_no_op() {
        let index = FileContentIndex::create_in_ram();
        index.index_files(vec![]).unwrap();
        assert!(index.search("anything", None, 10).unwrap().is_empty());
    }

    /// NF-37: `CommitSearchIndex`'s identical `delete_repo` proof, for
    /// this index -- a sibling repo's identically-worded file must
    /// survive untouched.
    #[test]
    fn delete_repo_removes_only_that_repositorys_own_documents() {
        let repo_a = RepoId::generate();
        let repo_b = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        index
            .index_files(vec![file(repo_a, "a.rs", "a1", "fn shared_marker() {}"), file(repo_b, "b.rs", "b1", "fn shared_marker() {}")])
            .unwrap();
        assert_eq!(index.search("shared_marker", None, 10).unwrap().len(), 2);

        index.delete_repo(repo_a).unwrap();

        let remaining = index.search("shared_marker", None, 10).unwrap();
        assert_eq!(remaining.len(), 1, "only repo_a's document should be gone, got {remaining:?}");
        assert_eq!(remaining[0].repo_id, repo_b, "repo_b's own file must survive untouched");
    }

    #[test]
    fn deleting_a_repo_with_nothing_indexed_is_a_harmless_no_op() {
        let index = FileContentIndex::create_in_ram();
        index.delete_repo(RepoId::generate()).unwrap();
    }

    /// A real user request ("in the list of found files, highlight the
    /// matches, if possible"): `highlighted_ranges` must point at the
    /// *actual* matched term inside `snippet`, not just be non-empty --
    /// slicing `snippet` at each range must reproduce the query term
    /// (case-insensitively, tantivy's own default tokenizer lowercases).
    /// `snippet` itself must be a real excerpt around the match, not the
    /// whole file crammed into one field.
    #[test]
    fn search_returns_a_real_snippet_with_ranges_that_point_at_the_actual_match() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        let long_preamble = "// padding line above the match\n".repeat(5);
        let content = format!("{long_preamble}fn authenticate(token: &str) -> bool {{ validate(token) }}\n");
        index.index_files(vec![file(repo, "src/auth.rs", "a1", &content)]).unwrap();

        let hits = index.search("authenticate", Some(repo), 10).unwrap();
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];

        assert!(!hit.snippet.is_empty(), "snippet must be non-empty for a real match");
        assert!(hit.snippet.len() < content.len(), "snippet must be a real excerpt, not the whole file");
        assert!(!hit.highlighted_ranges.is_empty(), "a real match must produce at least one highlighted range");

        for (start, end) in &hit.highlighted_ranges {
            let matched_text = &hit.snippet[*start..*end];
            assert_eq!(
                matched_text.to_ascii_lowercase(),
                "authenticate",
                "each highlighted range must slice out the real matched term from the snippet, got {matched_text:?} in {:?}",
                hit.snippet
            );
        }
    }

    fn doc_count(index: &FileContentIndex) -> u64 {
        index.reader.searcher().num_docs()
    }

    /// Every push that touches a file indexes it again; the same blob of the same path must
    /// still be one document, or a search lists the same place of the same file many times.
    #[test]
    fn the_same_blob_of_a_path_is_indexed_once() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        let again = || vec![file(repo, "src/lib.rs", "b1", "fn lifecycle() {}")];
        index.index_files(again()).unwrap();
        index.index_files(again()).unwrap();
        index.index_files(again()).unwrap();
        assert_eq!(doc_count(&index), 1, "three pushes of one blob make one document");
        let hits = index.search("lifecycle", None, 10).unwrap();
        assert_eq!(hits.len(), 1, "one place of one file is listed once, got {hits:?}");
    }

    #[test]
    fn the_same_blob_repeated_inside_one_batch_is_indexed_once() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        index.index_files(vec![file(repo, "a.rs", "b1", "fn lifecycle() {}"), file(repo, "a.rs", "b1", "fn lifecycle() {}")]).unwrap();
        assert_eq!(doc_count(&index), 1);
    }

    /// The index keeps historical revisions on purpose: a new blob of a path is a new document.
    /// Removing duplicates must not turn into "one document per path".
    #[test]
    fn a_new_revision_of_a_path_is_kept_next_to_the_old_one() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        index.index_files(vec![file(repo, "a.rs", "old", "fn lifecycle() {}")]).unwrap();
        index.index_files(vec![file(repo, "a.rs", "new", "fn lifecycle() { changed(); }")]).unwrap();
        assert_eq!(doc_count(&index), 2);
        let hits = index.search("lifecycle", None, 10).unwrap();
        let blobs: std::collections::BTreeSet<_> = hits.iter().map(|h| h.blob_oid.clone()).collect();
        assert_eq!(blobs, ["new", "old"].map(String::from).into_iter().collect());
    }

    /// Copies that an earlier build already wrote stay in an existing on-disk index. A search
    /// must list each (repo, path, blob) once, and the copies must not eat the page: a distinct
    /// file still shows up within `limit`.
    #[test]
    fn copies_already_in_the_index_are_listed_once_and_do_not_push_other_files_out() {
        let repo = RepoId::generate();
        let index = FileContentIndex::create_in_ram();
        let copies: Vec<IndexedFile> = (0..30).map(|_| file(repo, "evidence/manifest.json", "m1", "lifecycle lifecycle lifecycle lifecycle")).collect();
        index.add_files_without_check(copies).unwrap();
        index.add_files_without_check(vec![file(repo, "src/other.rs", "o1", "fn lifecycle() {}")]).unwrap();
        assert_eq!(doc_count(&index), 31, "the fixture holds 30 copies and one other file");

        let hits = index.search("lifecycle", None, 2).unwrap();
        let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
        assert_eq!(paths.len(), 2, "two distinct files fit in a page of two, got {paths:?}");
        assert!(paths.contains(&"evidence/manifest.json") && paths.contains(&"src/other.rs"), "got {paths:?}");
    }
}
