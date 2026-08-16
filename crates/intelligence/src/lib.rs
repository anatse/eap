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

use common::{Error, RepoId, Result};
use protobuf::Message;
use scip::types::{Index, SymbolRole};
use sqlx::PgPool;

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
}
