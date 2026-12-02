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

pub mod code_chunks;

use async_trait::async_trait;
use common::{Error, Oid, RepoId, Result};
use metadata::{
    CommitIndexRepository, IndexedCommit, MergeRequest, MergeRequestRepository, MrReview,
    MrReviewRepository, TaskReference, TaskReferenceRepository,
};
use protobuf::Message;
use scip::types::{Index, SymbolRole};
use sqlx::PgPool;
use std::collections::HashMap;
use std::path::Path;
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

/// `(symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char)`.
type OccurrenceRow = (String, Option<String>, String, bool, i32, i32, i32, i32);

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
    pub async fn index_scip_bytes(
        &self,
        repo_id: RepoId,
        commit_sha: &str,
        scip_bytes: &[u8],
    ) -> Result<usize> {
        let index = Index::parse_from_bytes(scip_bytes)
            .map_err(|e| Error::InvalidInput(format!("failed to parse SCIP index: {e}")))?;

        // Phase 8, 8d-3 (plan §10.14): `relative_path` is set by whoever
        // uploaded the index, and it participates in path-glob matching
        // once a later slice reads these rows back for L3 sverka -- an
        // absolute path or a `..` segment could misattribute a file to
        // the wrong element. Rejected on receipt, for the whole index at
        // once (checked before any row is built, not discovered mid-
        // transaction): a corrupt/hostile index must leave the previous
        // one intact, the same `3-S4` discipline a malformed protobuf
        // already gets.
        for doc in &index.documents {
            if doc.relative_path.starts_with('/')
                || doc.relative_path.split('/').any(|segment| segment == "..")
            {
                return Err(Error::InvalidInput(format!(
                    "document path {:?} is absolute or contains '..'",
                    doc.relative_path
                )));
            }
        }

        let mut rows: Vec<OccurrenceRow> = Vec::new();
        for doc in &index.documents {
            for occ in &doc.occurrences {
                if occ.symbol.is_empty() {
                    continue;
                }
                let Some((start_line, start_char, end_line, end_char)) =
                    normalize_range(&occ.range)
                else {
                    continue;
                };
                let is_definition = occ.symbol_roles & (SymbolRole::Definition as i32) != 0;
                // Only the document(s) that actually define a symbol
                // carry it in their own `symbols` list (SCIP's own
                // model) -- a plain reference occurrence has no display
                // name of its own, so this is `None` far more often than
                // `Some`, by design, not a bug.
                let display_name = doc
                    .symbols
                    .iter()
                    .find(|s| s.symbol == occ.symbol)
                    .map(|s| s.display_name.clone())
                    .filter(|n| !n.is_empty());
                rows.push((
                    occ.symbol.clone(),
                    display_name,
                    doc.relative_path.clone(),
                    is_definition,
                    start_line,
                    start_char,
                    end_line,
                    end_char,
                ));
            }
        }

        let mut tx = self
            .db_pool
            .begin()
            .await
            .map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;
        sqlx::query("DELETE FROM code_symbol_occurrence WHERE repo_id = $1 AND commit_sha = $2")
            .bind(repo_id.as_uuid())
            .bind(commit_sha)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                Error::Other(format!(
                    "failed to clear the prior index for this commit: {e}"
                ))
            })?;
        for (
            symbol,
            display_name,
            relative_path,
            is_definition,
            start_line,
            start_char,
            end_line,
            end_char,
        ) in &rows
        {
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
        tx.commit()
            .await
            .map_err(|e| Error::Other(format!("failed to commit the index: {e}")))?;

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
    pub async fn find_occurrences(
        &self,
        repo_id: RepoId,
        query: &str,
        only_definitions: bool,
    ) -> Result<Vec<Occurrence>> {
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

    /// Task 8d-4b (plan §8.19): every occurrence stored for one
    /// `(repo_id, commit_sha)`, unfiltered -- what L3 sverka (`l3::evaluate`)
    /// needs as its own input, distinct from [`Self::find_occurrences`]'s
    /// symbol/name-search shape built for a human or agent typing a query,
    /// not a caller that already knows exactly which commit it's checking
    /// and wants everything.
    pub async fn list_occurrences_for_commit(
        &self,
        repo_id: RepoId,
        commit_sha: &str,
    ) -> Result<Vec<Occurrence>> {
        let rows: Vec<Occurrence> = sqlx::query_as(
            "SELECT symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char \
             FROM code_symbol_occurrence \
             WHERE repo_id = $1 AND commit_sha = $2 \
             ORDER BY relative_path, start_line",
        )
        .bind(repo_id.as_uuid())
        .bind(commit_sha)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list occurrences for commit: {e}")))?;

        Ok(rows)
    }
}

/// One `decision_record` row -- the "why" node this graph adds that
/// nothing else in the schema already captures. Attaches to a commit
/// sha, an MR, or both (`decision_record_must_attach_to_something`'s
/// own `CHECK`) -- never neither, which [`RationaleGraph::create_decision_record`]
/// also validates app-side so a caller gets a clear [`Error::InvalidInput`]
/// instead of a raw constraint-violation message.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRecord {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub title: String,
    pub body: String,
    pub author_subject: String,
    pub commit_sha: Option<Oid>,
    pub mr_id: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// NF-4 (`tasks/new_features_plan.md`): `"human"` or `"agent"`,
    /// derived from the real `auth::pat::TokenKind` at write time
    /// (`crates/agentgw::record_decision`) -- never caller-asserted, the
    /// same immutable-fact reasoning `agent_provenance.token_kind`
    /// already established.
    pub author_kind: String,
    /// The calling agent's own self-reported confidence, `0.0..=1.0` --
    /// genuinely unrecoverable for a row that predates this column, so
    /// `None` rather than a fabricated default.
    pub confidence: Option<f32>,
}

// sqlx 0.9 requires query strings to be `&'static str` and `RepoId`/`Oid`
// have no `sqlx::Decode` impl -- the same "decode into a plain tuple,
// convert by hand" shape `crates/metadata`'s own repositories already use
// (e.g. `merge_request.rs::row_to_mr`), reused here rather than inventing
// a different pattern for this crate's own new table.
type DecisionRecordRow = (
    Uuid,
    Uuid,
    String,
    String,
    String,
    Option<String>,
    Option<Uuid>,
    chrono::DateTime<chrono::Utc>,
    String,
    Option<f32>,
);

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
        author_kind: row.8,
        confidence: row.9,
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
#[derive(Debug, Clone, PartialEq)]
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
        Self {
            db_pool,
            commit_index,
            merge_requests,
            mr_reviews,
            task_references,
        }
    }

    /// `commit_sha`/`mr_id`: at least one must be `Some` -- mirrors
    /// `decision_record_must_attach_to_something`, checked here first so
    /// a caller sees [`Error::InvalidInput`], not a raw Postgres
    /// constraint-violation string.
    /// NF-4: `author_kind` is always caller-derived from a real
    /// `TokenKind` (`crates/agentgw::record_decision`'s own doc explains
    /// why), never taken on faith from arbitrary input -- callers within
    /// this workspace, not an external API consumer.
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
        author_kind: &str,
        confidence: Option<f32>,
    ) -> Result<DecisionRecord> {
        if commit_sha.is_none() && mr_id.is_none() {
            return Err(Error::InvalidInput(
                "a decision record must attach to a commit_sha, an mr_id, or both".to_string(),
            ));
        }
        let row: DecisionRecordRow = sqlx::query_as(
            "INSERT INTO decision_record (id, repo_id, title, body, author_subject, commit_sha, mr_id, author_kind, confidence) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             RETURNING id, repo_id, title, body, author_subject, commit_sha, mr_id, created_at, author_kind, confidence",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(title)
        .bind(body)
        .bind(author_subject)
        .bind(commit_sha.map(|s| s.as_str()))
        .bind(mr_id)
        .bind(author_kind)
        .bind(confidence)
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
    pub async fn rationale_for_commit(
        &self,
        repo_id: RepoId,
        sha: &Oid,
    ) -> Result<RationaleBundle> {
        let commit = self.commit_index.get_commit(repo_id, sha).await?;
        let decision_records = self.decision_records_for_commit(repo_id, sha).await?;
        let task_references = self.task_references.list_references(repo_id, sha).await?;

        let merge_request = self
            .merge_requests
            .find_by_merge_commit(repo_id, sha)
            .await?;
        let (mr_reviews, mr_decision_records) = match &merge_request {
            Some(mr) => (
                self.mr_reviews.list_reviews(mr.id).await?,
                self.decision_records_for_mr(mr.id).await?,
            ),
            None => (Vec::new(), Vec::new()),
        };

        Ok(RationaleBundle {
            commit,
            decision_records,
            merge_request,
            mr_reviews,
            mr_decision_records,
            task_references,
        })
    }

    async fn decision_records_for_commit(
        &self,
        repo_id: RepoId,
        sha: &Oid,
    ) -> Result<Vec<DecisionRecord>> {
        let rows: Vec<DecisionRecordRow> = sqlx::query_as(
            "SELECT id, repo_id, title, body, author_subject, commit_sha, mr_id, created_at, author_kind, confidence \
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
            "SELECT id, repo_id, title, body, author_subject, commit_sha, mr_id, created_at, author_kind, confidence \
             FROM decision_record WHERE mr_id = $1 ORDER BY created_at",
        )
        .bind(mr_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to query decision records for an MR: {e}")))?;
        rows.into_iter().map(row_to_decision_record).collect()
    }
}

/// Phase 7, 7C (`ARCHITECTURE.md` §4.13's Semantic Index: "Embedder +
/// VectorIndex traits ... model- and store-agnostic like storage/
/// broker"). Model-agnostic text embedding, swappable behind this trait
/// the same way `BlobStore`/`SecretStore` are swappable elsewhere in
/// this workspace. The one real impl today, [`FastEmbedEmbedder`], is a
/// local ONNX model loaded from an operator-provided bundle -- there is no
/// network fallback and no per-query external API cost.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// One embedding vector per input text, same order.
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;

    /// The fixed output dimension every vector this embedder produces --
    /// `commit_embedding`'s own `vector(384)` column needs this to be a
    /// real, queryable fact, not a silently assumed constant at the call
    /// site.
    fn dimensions(&self) -> usize;

    /// NF-3 (`tasks/new_features_plan.md`; already sketched, never built,
    /// in `ARCHITECTURE.md` §4.13 -- "recorded alongside every vector"):
    /// a stable identifier for the real model producing this embedder's
    /// vectors, written onto every `commit_embedding` row
    /// (`PgVectorIndex::upsert_commit_embedding`) and used to filter a
    /// search back down to one model's own vector space
    /// (`PgVectorIndex::search_commits`). Without this, swapping models
    /// (NF-38) is undocumented and unreproducible, and a mixed-model
    /// table would return silently meaningless cross-model cosine
    /// distances.
    fn model_id(&self) -> &str;
}

/// `pub`, not just crate-private: NF-27's `LazyEmbedder` (`apps/server`)
/// needs these exact values for its own `dimensions()`/`model_id()` (real
/// answers with no model access), and duplicating the literals there
/// instead would risk silent drift.
///
/// NF-38 (§5.1, "which multilingual model" -- product-owner answer:
/// `MultilingualE5Small`): still `384`, the *same* dimension the original
/// `BAAI/bge-small-en-v1.5` produced -- the whole reason NF-3's migration
/// never needed a second column/index for this swap, per NF-38's own
/// spike finding. Named generically now (not `BGE_SMALL_*`), since that
/// name described the *previous* model, not this crate's own concept.
pub const EMBEDDING_DIMENSIONS: usize = 384;
pub const EMBEDDING_MODEL_ID: &str = "intfloat/multilingual-e5-small";

/// `intfloat/multilingual-e5-small` via `fastembed` (`EmbeddingModel::
/// MultilingualE5Small`) -- NF-38's real product-owner-decided swap off
/// the original `BAAI/bge-small-en-v1.5`: 100+ languages including
/// Russian (§5.1's own RU/CIS market focus), at the identical 384-dim
/// output the previous model produced (confirmed directly against
/// `fastembed 5.17.4`'s own `ModelInfo` table before this swap, matching
/// NF-38's own already-run spike). Real/published, spiked live the same
/// way the original model was (a throwaway `cargo run`, a real ONNX
/// download on first use, two real sentences in, two real 384-dim
/// vectors out) before this struct's own model selection changed.
pub struct FastEmbedEmbedder {
    // `fastembed::TextEmbedding::embed` takes `&mut self` (an ONNX
    // session isn't safely `Sync` for concurrent inference calls) and
    // inference is real, blocking CPU work -- `std::sync::Mutex` (not
    // `tokio::sync::Mutex`) because every lock is only ever held inside
    // `spawn_blocking`, never held across an `.await`.
    model: Arc<std::sync::Mutex<fastembed::TextEmbedding>>,
    batch_size: usize,
}

impl FastEmbedEmbedder {
    /// `model_dir`: a read-only local bundle containing the ONNX model and
    /// tokenizer files. The bundle is deliberately supplied by the image or
    /// a mounted volume; this constructor never contacts Hugging Face and
    /// never creates a cache as a side effect.
    pub fn new(model_dir: std::path::PathBuf) -> Result<Self> {
        let threads = std::thread::available_parallelism()
            .map(|parallelism| parallelism.get().min(4))
            .unwrap_or(1);
        Self::new_with_intra_threads(model_dir, threads)
    }

    /// Constructs the model from a local bundle with an explicit ONNX Runtime intra-op thread
    /// cap.  `fastembed` otherwise uses every CPU available to the process;
    /// on a 72-core host that creates a large thread/allocator footprint and
    /// makes a background backfill look like a memory leak.  The server
    /// supplies this from `APP_EMBEDDING_INTRA_THREADS` so deployments can
    /// choose the throughput/memory trade-off for their own node size.
    pub fn new_with_intra_threads(
        model_dir: std::path::PathBuf,
        intra_threads: usize,
    ) -> Result<Self> {
        Self::new_with_options(model_dir, intra_threads, 1)
    }

    /// Constructs the model with both ONNX thread and inference batch caps.
    /// A small batch is intentionally the safe default for a long-running
    /// indexer: fastembed's default is 256 and ONNX Runtime's memory pattern
    /// is shaped by each dynamic batch, retaining a high-water mark when file
    /// lengths vary. The server exposes this as a deployment setting so a
    /// larger node may trade memory headroom for throughput deliberately.
    pub fn new_with_options(
        model_dir: std::path::PathBuf,
        intra_threads: usize,
        batch_size: usize,
    ) -> Result<Self> {
        let model = load_local_embedding_model(&model_dir, intra_threads.max(1))?;
        Ok(Self {
            model: Arc::new(std::sync::Mutex::new(model)),
            batch_size: batch_size.max(1),
        })
    }
}

/// Loads the fixed multilingual-E5 bundle without using fastembed's
/// Hugging-Face-backed constructor. A portable bundle keeps the model at
/// `onnx/model.onnx` (with `model.onnx` accepted for simple image layers) and
/// the four tokenizer JSON files at its root. Every file is read explicitly,
/// so a partial mount fails with the missing filename instead of triggering a
/// hidden network download.
fn load_local_embedding_model(
    model_dir: &Path,
    intra_threads: usize,
) -> Result<fastembed::TextEmbedding> {
    configure_onnx_runtime(intra_threads);

    fn read_required(model_dir: &Path, candidates: &[&str], label: &str) -> Result<Vec<u8>> {
        for relative in candidates {
            let path = model_dir.join(relative);
            match std::fs::read(&path) {
                Ok(bytes) => return Ok(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(Error::Other(format!(
                        "failed to read embedding model bundle file {}: {error}",
                        path.display()
                    )));
                }
            }
        }
        Err(Error::Other(format!(
            "embedding model bundle is incomplete at {}: missing {label} (expected one of {})",
            model_dir.display(),
            candidates.join(", ")
        )))
    }

    let model = fastembed::UserDefinedEmbeddingModel::new(
        read_required(
            model_dir,
            &["onnx/model.onnx", "model.onnx"],
            "the ONNX model",
        )?,
        fastembed::TokenizerFiles {
            tokenizer_file: read_required(model_dir, &["tokenizer.json"], "tokenizer.json")?,
            config_file: read_required(model_dir, &["config.json"], "config.json")?,
            special_tokens_map_file: read_required(
                model_dir,
                &["special_tokens_map.json"],
                "special_tokens_map.json",
            )?,
            tokenizer_config_file: read_required(
                model_dir,
                &["tokenizer_config.json"],
                "tokenizer_config.json",
            )?,
        },
    )
    .with_pooling(fastembed::Pooling::Mean);
    let options = fastembed::InitOptionsUserDefined::new().with_intra_threads(intra_threads);
    fastembed::TextEmbedding::try_new_from_user_defined(model, options).map_err(|error| {
        Error::Other(format!(
            "failed to load the local embedding model bundle at {}: {error}",
            model_dir.display()
        ))
    })
}

/// Configure the process-global ONNX Runtime pool before fastembed creates its
/// first session. fastembed exposes the intra-op session setting, but not the
/// global pool's inter-op or spin controls. Without this, idle inference
/// workers can busy-wait indefinitely in a long-lived server.
fn configure_onnx_runtime(intra_threads: usize) {
    static CONFIGURED: std::sync::Once = std::sync::Once::new();
    CONFIGURED.call_once(|| {
        let options = match ort::environment::GlobalThreadPoolOptions::default()
            .with_intra_threads(intra_threads.max(1))
        {
            Ok(options) => options,
            Err(error) => {
                tracing::warn!(%error, "failed to configure ONNX Runtime intra-op thread pool");
                return;
            }
        };
        let options = match options.with_inter_threads(1) {
            Ok(options) => options,
            Err(error) => {
                tracing::warn!(%error, "failed to configure ONNX Runtime inter-op thread pool");
                return;
            }
        };
        let options = match options.with_spin_control(false) {
            Ok(options) => options,
            Err(error) => {
                tracing::warn!(%error, "failed to disable ONNX Runtime thread spinning");
                return;
            }
        };
        if !ort::init().with_global_thread_pool(options).commit() {
            tracing::debug!("ONNX Runtime environment was already configured");
        }
    });
}

/// The sequence length `fastembed` truncates every passage to for this
/// bundle (`DEFAULT_MAX_LENGTH` in `text_embedding/mod.rs`, 5.17.4, further
/// clamped by the tokenizer's own `model_max_length`). Content past this
/// point never reaches the model, so it also never costs anything — which is
/// why a passage's cost saturates rather than growing with its file size.
const EMBEDDING_MAX_SEQUENCE_TOKENS: usize = 512;

/// Deliberately pessimistic bytes-per-token divisor for [`estimated_tokens`].
///
/// The real count is only knowable from the tokenizer, which lives inside
/// `fastembed::TextEmbedding` and is not reachable from here. Two is well
/// below what this corpus actually produces (source code and English run
/// nearer 3.5-4 bytes per token; UTF-8 Cyrillic nearer 4-6), so the estimate
/// *over*-counts tokens and the budget below errs toward smaller chunks and
/// less memory rather than toward overshooting it.
const ESTIMATED_BYTES_PER_TOKEN: usize = 2;

/// How many token positions one passage will occupy in an inference chunk.
fn estimated_tokens(text: &str) -> usize {
    text.len()
        .div_ceil(ESTIMATED_BYTES_PER_TOKEN)
        .clamp(1, EMBEDDING_MAX_SEQUENCE_TOKENS)
}

/// Splits `texts` into the inference chunks `fastembed` should actually be
/// handed, each returned as the caller indices belonging to it.
///
/// **Why this exists rather than passing `batch_size` straight through.**
/// `fastembed` splits whatever slice it is given with a plain
/// `texts.chunks(batch_size)` (`text_embedding/impl.rs`, 5.17.4), tokenises
/// each chunk with `PaddingStrategy::BatchLongest` and truncation at
/// `max_length` (`common.rs`, same version), and allocates that chunk's ONNX
/// input as `longest_in_chunk * chunk_len` positions. So a count-based batch
/// buys throughput only when the passages in it happen to be the same
/// length, and loses badly when they are not: a chunk of 32 that mixes one
/// long source file with 31 short ones runs the model over `32 * 512`
/// positions to embed maybe `1_100` tokens of real content. That is the live
/// 2026-09-06 regression this function exists to remove — raising the batch
/// from 1 to 32 doubled RSS (1.5 → 3.0 GB) and stalled visible backfill
/// progress for 195 seconds, because the extra padding cost more than the
/// amortised model call saved.
///
/// Sorting by length alone is *not* enough, and the cost model in this
/// module's tests is what showed it: it takes the same corpus from 32_768
/// padded positions down to 17_344, still three times the 5_776 a batch of 1
/// pays, because one chunk still straddles the boundary between the short
/// passages and the long ones. So the chunk is budgeted by **token
/// positions** instead of by count: `batch_size * EMBEDDING_MAX_SEQUENCE_TOKENS`
/// is the ceiling, which keeps `embedding_batch_size`'s meaning ("how much
/// inference memory may I use, in units of one full-length sequence") while
/// making it the thing actually bounded. Peak chunk memory is then
/// independent of how the corpus's lengths happen to be distributed, which
/// is the property count-based batching never had.
///
/// A useful consequence at the default of 1: short passages are now packed
/// together up to the same 512-position ceiling a single full-length passage
/// already occupied, so the default gets fewer model calls at unchanged peak
/// memory rather than staying at one passage per call.
///
/// Reordering passages is safe. Mean pooling multiplies by the tokenizer's
/// attention mask before summing (`pooling.rs`) and the mask is fed to the
/// model itself, so padded positions contribute nothing: one passage's
/// embedding does not depend on which passages shared its chunk.
fn plan_inference_batches(texts: &[String], batch_size: usize) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..texts.len()).collect();
    // Stable, so equal-length passages keep the caller's own relative order
    // and the plan is deterministic for a given input.
    order.sort_by_key(|&index| texts.get(index).map_or(0, |text| estimated_tokens(text)));

    let budget = batch_size.max(1) * EMBEDDING_MAX_SEQUENCE_TOKENS;
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut current_max = 0usize;
    for index in order {
        let tokens = texts.get(index).map_or(1, |text| estimated_tokens(text));
        // Because `order` is ascending, `tokens` is this chunk's new longest.
        if !current.is_empty() && (current.len() + 1) * tokens > budget {
            batches.push(std::mem::take(&mut current));
            current_max = 0;
        }
        current_max = current_max.max(tokens);
        current.push(index);
        debug_assert!(
            current.len() * current_max <= budget || current.len() == 1,
            "a chunk may exceed the budget only when a single passage does"
        );
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Undoes [`plan_inference_batches`]'s reordering: `embedded[k]` is the vector for
/// `texts[order[k]]`, and every caller here zips the result straight back
/// onto its own input slice, so the caller's order must be restored before
/// returning.
fn restore_caller_order(order: &[usize], embedded: Vec<Vec<f32>>) -> Result<Vec<Vec<f32>>> {
    if embedded.len() != order.len() {
        return Err(Error::Other(format!(
            "embedding model returned {} vectors for {} passages",
            embedded.len(),
            order.len()
        )));
    }
    let mut restored: Vec<Option<Vec<f32>>> =
        std::iter::repeat_with(|| None).take(order.len()).collect();
    for (position, embedding) in order.iter().zip(embedded) {
        let Some(slot) = restored.get_mut(*position) else {
            return Err(Error::Other(format!(
                "embedding order index {position} is out of range for {} passages",
                order.len()
            )));
        };
        *slot = Some(embedding);
    }
    restored
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            Error::Other("embedding order did not cover every passage exactly once".to_string())
        })
}

#[async_trait]
impl Embedder for FastEmbedEmbedder {
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let texts = texts.to_vec();
        let model = self.model.clone();
        let batch_size = self.batch_size;
        // spawn_blocking: real, synchronous CPU inference must not run
        // directly on an async worker thread, the same reasoning any
        // CPU-bound work in an async context needs regardless of how
        // fast a small batch usually is.
        tokio::task::spawn_blocking(move || {
            let mut model = model
                .lock()
                .map_err(|_| Error::Other("embedding model mutex poisoned".to_string()))?;
            // Chunking is done here, not delegated to `fastembed`'s own
            // count-based `chunks(batch_size)` -- see
            // `plan_inference_batches` for why a count is the wrong unit and
            // what it cost live. Each planned chunk is handed over whole
            // (`Some(chunk.len())`), so `fastembed` re-splits it into exactly
            // the one batch it was planned as.
            let plan = plan_inference_batches(&texts, batch_size);
            let mut order: Vec<usize> = Vec::with_capacity(texts.len());
            let mut embedded: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
            for chunk in plan {
                let refs: Vec<&str> = chunk
                    .iter()
                    .filter_map(|&index| texts.get(index).map(String::as_str))
                    .collect();
                let chunk_size = refs.len();
                let mut vectors = model
                    .embed(refs, Some(chunk_size.max(1)))
                    .map_err(|e| Error::Other(format!("embedding failed: {e}")))?;
                embedded.append(&mut vectors);
                order.extend(chunk);
            }
            restore_caller_order(&order, embedded)
        })
        .await
        .map_err(|e| Error::Other(format!("embedding task panicked: {e}")))?
    }

    fn dimensions(&self) -> usize {
        EMBEDDING_DIMENSIONS
    }

    fn model_id(&self) -> &str {
        EMBEDDING_MODEL_ID
    }
}

/// One semantic search hit. `distance` is pgvector's own real cosine
/// distance (`<=>`, 0.0 identical, 2.0 maximally dissimilar) --
/// deliberately not inverted into a derived "similarity score" here,
/// since a raw distance is the actual number pgvector returns, not one
/// this crate would have to keep in sync with any future distance
/// function change.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticHit {
    pub repo_id: RepoId,
    pub sha: String,
    pub distance: f64,
}

/// One semantic hit over a repository file. The blob oid is returned with
/// the path so an agent can fetch the exact indexed version instead of
/// silently reading a newer branch tip.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticFileHit {
    pub repo_id: RepoId,
    pub path: String,
    pub blob_oid: String,
    pub distance: f64,
}

/// One window of a source file, ready to store.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeChunkRow {
    pub start_line: i32,
    pub end_line: i32,
    pub preview: String,
    pub is_test: bool,
    pub embedding: Vec<f32>,
}

/// One semantic hit over a window of code: where it is, which version of the file it was cut from, and how
/// near it is to the query.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticCodeHit {
    pub repo_id: RepoId,
    pub path: String,
    pub blob_oid: String,
    pub start_line: i32,
    pub end_line: i32,
    pub preview: String,
    pub is_test: bool,
    pub distance: f64,
}

/// One semantic hit over Merge Request metadata. `source_sha` is the source
/// branch tip captured when this row was indexed; it is optional because a
/// branch can disappear while the MR record remains readable.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticMergeRequestHit {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub title: String,
    pub description: String,
    pub source_sha: Option<String>,
    pub distance: f64,
}

/// One semantic hit over an adopted OpenSpec requirement. The source SHA is
/// the spec projection revision from which this requirement was indexed.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticSpecRequirementHit {
    pub repo_id: RepoId,
    pub requirement_id: Uuid,
    pub capability_key: String,
    pub requirement_key: String,
    pub name: String,
    pub text: String,
    pub source_sha: String,
    pub distance: f64,
}

/// One semantic hit over an architecture model element.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticArchitectureElementHit {
    pub repo_id: RepoId,
    pub element_id: Uuid,
    pub stable_id: Option<String>,
    pub name: String,
    pub kind: String,
    pub source_sha: String,
    pub distance: f64,
}

/// One semantic hit over an ADR-like decision record.
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticDecisionRecordHit {
    pub repo_id: RepoId,
    pub decision_id: Uuid,
    pub title: String,
    pub body: String,
    pub commit_sha: Option<String>,
    pub mr_id: Option<Uuid>,
    pub author_kind: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub distance: f64,
}

/// Phase 7, 7C: `ARCHITECTURE.md`'s own "VectorIndex" trait naming,
/// swappable the same way [`Embedder`] is -- though [`PgVectorIndex`]
/// (real pgvector, reusing this platform's own Postgres, the phase's own
/// named default) is the only real implementation needed today.
#[async_trait]
pub trait VectorIndex: Send + Sync {
    /// Idempotent on `(repo_id, sha, model_id)` -- a redelivered
    /// `RepositoryUpdated` (Kafka's own at-least-once contract) re-embeds
    /// and overwrites the same row rather than erroring or duplicating,
    /// the same tolerance `commit_index`'s own upsert already has for
    /// the identical reason. NF-3: `model_id` (the producing embedder's
    /// own `Embedder::model_id()`) is part of the conflict target, not
    /// just a stored column -- two models' vectors for the same
    /// `(repo_id, sha)` coexist rather than one silently overwriting the
    /// other, which is what makes a safe re-embed (NF-38) possible.
    async fn upsert_commit_embedding(
        &self,
        repo_id: RepoId,
        sha: &str,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()>;

    /// Nearest neighbors by cosine distance, ascending (closest first),
    /// narrowed to one repository (ACL-filtering happens one layer up,
    /// the same "the caller filters" split `CodeIntelIndex`'s own
    /// queries use) **and to one embedding model's own vector space**.
    /// NF-3: without the `model_id` filter, a table holding more than
    /// one model's vectors would return silently meaningless cross-model
    /// cosine distances -- always pass the *querying* embedder's own
    /// `model_id()`, never a caller-supplied one.
    async fn search_commits(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticHit>>;
}

pub struct PgVectorIndex {
    db_pool: PgPool,
}

/// The identity of the embedding algorithm and input contract.  Changing
/// passage construction or dimensions must change this value so `missing`
/// backfill cannot mistake an old vector for current coverage.
pub const SEMANTIC_PROJECTION_SCHEMA_VERSION: &str = "v1";

pub const PROJECTION_COMMITS: &str = "commits";
pub const PROJECTION_FILES: &str = "files";
pub const PROJECTION_MERGE_REQUESTS: &str = "merge_requests";
pub const PROJECTION_SPEC_REQUIREMENTS: &str = "spec_requirements";
pub const PROJECTION_ARCHITECTURE_ELEMENTS: &str = "architecture_elements";
pub const PROJECTION_DECISIONS: &str = "decisions";
/// The windows of a source file (`code_chunk_embedding`), keyed by path and the file's blob oid.
pub const PROJECTION_CODE_CHUNKS: &str = "code_chunks";

impl PgVectorIndex {
    pub fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }

    /// Returns whether one semantic entity has the exact source identity
    /// requested by the current embedder and passage schema.  This is the
    /// durable decision used by `missing` startup backfill; the vector row
    /// itself is deliberately not treated as proof of freshness.
    pub async fn projection_is_current(
        &self,
        projection: &str,
        repo_id: RepoId,
        entity_key: &str,
        source_sha: Option<&str>,
        source_blob_oid: Option<&str>,
        model_id: &str,
    ) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM semantic_projection_coverage
                WHERE projection = $1 AND repo_id = $2 AND entity_key = $3
                  AND source_sha IS NOT DISTINCT FROM $4
                  AND source_blob_oid IS NOT DISTINCT FROM $5
                  AND model_id = $6 AND schema_version = $7
            )",
        )
        .bind(projection)
        .bind(repo_id.as_uuid())
        .bind(entity_key)
        .bind(source_sha)
        .bind(source_blob_oid)
        .bind(model_id)
        .bind(SEMANTIC_PROJECTION_SCHEMA_VERSION)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to check semantic projection coverage: {e}")))
    }

    /// Every file-content projection this repository already has, as
    /// `path -> source_blob_oid`, for one model and the current passage
    /// schema.  This is the freshness input a cold-start file backfill
    /// needs, and it deliberately differs from [`Self::projection_is_current`]
    /// on two points, both of which cost real time at scale:
    ///
    /// **One query per repository, not one per file.** A startup backfill
    /// walks every path in the tree; asking Postgres per path turns a warm,
    /// fully-covered repository into one network round trip per file for no
    /// result. The `(repo_id, projection, model_id)` index this reads is the
    /// one `0097-semantic-projection-coverage.sql` already creates.
    ///
    /// **Keyed on the blob oid, not on the repository tip.** A file's
    /// embedding is computed from its path and its content
    /// (`semantic_file_indexer::embedding_text`) and does not depend on which
    /// commit happened to be the branch tip when it was indexed. Coverage is
    /// nevertheless *recorded* with the tip in `source_sha`
    /// (`upsert_file_embedding`), so a tip-sensitive freshness check treats a
    /// single unrelated commit as invalidating every path in the repository
    /// and re-embeds the whole tree on the next restart — exactly the cost
    /// `REQ-OPS-004` promises a routine restart will not pay. The blob oid is
    /// the real content identity, and `model_id`/`schema_version` still cover
    /// the two ways an unchanged blob can legitimately need re-embedding.
    /// [`Self::projection_is_current`] keeps its stricter whole-identity
    /// semantics for the projections whose entity really is a commit.
    pub async fn file_coverage_snapshot(
        &self,
        repo_id: RepoId,
        model_id: &str,
    ) -> Result<HashMap<String, String>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT entity_key, source_blob_oid FROM semantic_projection_coverage
             WHERE projection = $1 AND repo_id = $2 AND model_id = $3 AND schema_version = $4
               AND source_blob_oid IS NOT NULL",
        )
        .bind(PROJECTION_FILES)
        .bind(repo_id.as_uuid())
        .bind(model_id)
        .bind(SEMANTIC_PROJECTION_SCHEMA_VERSION)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| {
            Error::Other(format!(
                "failed to read semantic file projection coverage: {e}"
            ))
        })?;
        Ok(rows.into_iter().collect())
    }

    /// Records coverage only after the embedding upsert succeeded.  The
    /// upsert is idempotent on the same identity, so retries cannot create
    /// duplicate coverage rows.
    pub async fn record_projection_coverage(
        &self,
        projection: &str,
        repo_id: RepoId,
        entity_key: &str,
        source_sha: Option<&str>,
        source_blob_oid: Option<&str>,
        model_id: &str,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO semantic_projection_coverage
                (projection, repo_id, entity_key, source_sha, source_blob_oid, model_id, schema_version)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (projection, repo_id, entity_key, model_id) DO UPDATE
               SET source_sha = EXCLUDED.source_sha,
                   source_blob_oid = EXCLUDED.source_blob_oid,
                   schema_version = EXCLUDED.schema_version,
                   covered_at = now()",
        )
        .bind(projection)
        .bind(repo_id.as_uuid())
        .bind(entity_key)
        .bind(source_sha)
        .bind(source_blob_oid)
        .bind(model_id)
        .bind(SEMANTIC_PROJECTION_SCHEMA_VERSION)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record semantic projection coverage: {e}")))?;
        Ok(())
    }

    /// Stores the embedding for the current content of one path. Replaying
    /// a push is safe: `(repo, path, model)` is the file-content identity,
    /// while `blob_oid` tells readers which exact content was embedded.
    pub async fn upsert_file_embedding(
        &self,
        repo_id: RepoId,
        path: &str,
        source_sha: &str,
        blob_oid: &str,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let vector = pgvector::Vector::from(embedding.to_vec());
        sqlx::query(
            "INSERT INTO file_embedding (repo_id, path, blob_oid, model_id, embedding) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (repo_id, path, model_id) DO UPDATE SET blob_oid = EXCLUDED.blob_oid, embedding = EXCLUDED.embedding, created_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(path)
        .bind(blob_oid)
        .bind(model_id)
        .bind(vector)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store a file embedding: {e}")))?;
        self.record_projection_coverage(
            PROJECTION_FILES,
            repo_id,
            path,
            Some(source_sha),
            Some(blob_oid),
            model_id,
        )
        .await
    }

    /// Removes all model versions of a path after a Git deletion.
    pub async fn delete_file_embedding(&self, repo_id: RepoId, path: &str) -> Result<()> {
        sqlx::query("DELETE FROM file_embedding WHERE repo_id = $1 AND path = $2")
            .bind(repo_id.as_uuid())
            .bind(path)
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to delete a file embedding: {e}")))?;
        Ok(())
    }

    /// Repository deletion cleanup, mirroring `CommitSearchIndex::delete_repo`.
    pub async fn delete_file_embeddings_for_repo(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM file_embedding WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.db_pool)
            .await
            .map_err(|e| {
                Error::Other(format!(
                    "failed to delete file embeddings for repository: {e}"
                ))
            })?;
        Ok(())
    }

    /// Replaces every window of `path` with `rows`, cut from the blob `blob_oid`; coverage is recorded only
    /// after the rows are stored. A changed file leaves none of its old windows behind (a shorter file must
    /// not keep the tail of a longer one), and a retry of the same call gives the same rows.
    pub async fn replace_code_chunks(
        &self,
        repo_id: RepoId,
        path: &str,
        source_sha: &str,
        blob_oid: &str,
        model_id: &str,
        rows: &[CodeChunkRow],
    ) -> Result<()> {
        let mut tx =
            self.db_pool.begin().await.map_err(|e| {
                Error::Other(format!("failed to start a code chunk replacement: {e}"))
            })?;
        sqlx::query(
            "DELETE FROM code_chunk_embedding WHERE repo_id = $1 AND path = $2 AND model_id = $3",
        )
        .bind(repo_id.as_uuid())
        .bind(path)
        .bind(model_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to remove the old code chunks: {e}")))?;
        for (index, row) in rows.iter().enumerate() {
            sqlx::query(
                "INSERT INTO code_chunk_embedding (repo_id, path, chunk_index, blob_oid, model_id, start_line, end_line, preview, is_test, embedding) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(repo_id.as_uuid())
            .bind(path)
            .bind(i32::try_from(index).unwrap_or(i32::MAX))
            .bind(blob_oid)
            .bind(model_id)
            .bind(row.start_line)
            .bind(row.end_line)
            .bind(&row.preview)
            .bind(row.is_test)
            .bind(pgvector::Vector::from(row.embedding.clone()))
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to store a code chunk: {e}")))?;
        }
        tx.commit().await.map_err(|e| {
            Error::Other(format!("failed to commit the code chunks of {path}: {e}"))
        })?;
        self.record_projection_coverage(
            PROJECTION_CODE_CHUNKS,
            repo_id,
            path,
            Some(source_sha),
            Some(blob_oid),
            model_id,
        )
        .await
    }

    /// Removes the windows (and the coverage record) of a path after a Git deletion, a rename, or when the
    /// file stopped being indexable.
    pub async fn delete_code_chunks(&self, repo_id: RepoId, path: &str) -> Result<()> {
        sqlx::query("DELETE FROM code_chunk_embedding WHERE repo_id = $1 AND path = $2")
            .bind(repo_id.as_uuid())
            .bind(path)
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to delete code chunks: {e}")))?;
        sqlx::query("DELETE FROM semantic_projection_coverage WHERE projection = $1 AND repo_id = $2 AND entity_key = $3")
            .bind(PROJECTION_CODE_CHUNKS)
            .bind(repo_id.as_uuid())
            .bind(path)
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to delete the code chunk coverage: {e}")))?;
        Ok(())
    }

    /// Repository deletion cleanup (the rows go with the repository by `ON DELETE CASCADE`; this is for the
    /// event that arrives while the repository row is already gone).
    pub async fn delete_code_chunks_for_repo(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM code_chunk_embedding WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.db_pool)
            .await
            .map_err(|e| {
                Error::Other(format!("failed to delete code chunks for repository: {e}"))
            })?;
        Ok(())
    }

    /// Every file whose windows are current for this model and passage schema, as `path -> blob_oid`; the
    /// cold-start backfill skips a file whose blob is in it. Same shape and reasons as
    /// [`Self::file_coverage_snapshot`].
    pub async fn code_chunk_coverage_snapshot(
        &self,
        repo_id: RepoId,
        model_id: &str,
    ) -> Result<HashMap<String, String>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT entity_key, source_blob_oid FROM semantic_projection_coverage
             WHERE projection = $1 AND repo_id = $2 AND model_id = $3 AND schema_version = $4
               AND source_blob_oid IS NOT NULL",
        )
        .bind(PROJECTION_CODE_CHUNKS)
        .bind(repo_id.as_uuid())
        .bind(model_id)
        .bind(SEMANTIC_PROJECTION_SCHEMA_VERSION)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read code chunk coverage: {e}")))?;
        Ok(rows.into_iter().collect())
    }

    /// The windows of code nearest to the query by cosine distance, at most `per_file` of any one file (a
    /// long file whose windows are all near must not fill the answer), nearest first.
    pub async fn search_code_chunks(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
        per_file: i64,
        include_tests: bool,
    ) -> Result<Vec<SemanticCodeHit>> {
        self.search_code_chunks_in(
            &[repo_id],
            model_id,
            query_embedding,
            limit,
            per_file,
            include_tests,
        )
        .await
    }

    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_code_chunks_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
        per_file: i64,
        include_tests: bool,
    ) -> Result<Vec<SemanticCodeHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        // The HNSW index is approximate and the repository filter is applied after it: with the default search
        // width (40) the true nearest window of a repository can be missed, which a search over thousands of
        // similar windows of code does see. A wider search for this query only.
        let mut tx = self
            .db_pool
            .begin()
            .await
            .map_err(|e| Error::Other(format!("failed to start a code chunk search: {e}")))?;
        sqlx::query("SET LOCAL hnsw.ef_search = 400")
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to widen the vector search: {e}")))?;
        type CodeHitRow = (Uuid, String, String, i32, i32, String, bool, f64);
        let rows: Vec<CodeHitRow> = sqlx::query_as(
            "SELECT repo_id, path, blob_oid, start_line, end_line, preview, is_test, distance FROM (
                 SELECT repo_id, path, blob_oid, start_line, end_line, preview, is_test, (embedding <=> $3) AS distance,
                        ROW_NUMBER() OVER (PARTITION BY repo_id, path ORDER BY embedding <=> $3) AS rank_in_file
                   FROM (SELECT * FROM code_chunk_embedding WHERE repo_id = ANY($1) AND model_id = $2 AND ($7 OR NOT is_test) ORDER BY embedding <=> $3 LIMIT $4) nearest
             ) ranked WHERE rank_in_file <= $5 ORDER BY distance LIMIT $6",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind((limit * 6).max(30))
        .bind(per_file.max(1))
        .bind(limit)
        .bind(include_tests)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to search code chunks: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| Error::Other(format!("failed to finish a code chunk search: {e}")))?;
        Ok(rows
            .into_iter()
            .map(
                |(repo_id, path, blob_oid, start_line, end_line, preview, is_test, distance)| {
                    SemanticCodeHit {
                        repo_id: RepoId::new(repo_id),
                        path,
                        blob_oid,
                        start_line,
                        end_line,
                        preview,
                        is_test,
                        distance,
                    }
                },
            )
            .collect())
    }

    /// Finds current-file embeddings by cosine distance. ACL filtering is
    /// intentionally left to the MCP/API caller, exactly as for commit
    /// semantic search; this store has no authorization context.
    /// Finds current-file embeddings of one repository; see `search_files_in`.
    pub async fn search_files(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticFileHit>> {
        self.search_files_in(&[repo_id], model_id, query_embedding, limit)
            .await
    }

    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_files_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticFileHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        let rows: Vec<(Uuid, String, String, f64)> = sqlx::query_as(
            "SELECT repo_id, path, blob_oid, (embedding <=> $3) AS distance FROM file_embedding \
             WHERE repo_id = ANY($1) AND model_id = $2 ORDER BY embedding <=> $3 LIMIT $4",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to search file embeddings: {e}")))?;
        Ok(rows
            .into_iter()
            .map(|(repo_id, path, blob_oid, distance)| SemanticFileHit {
                repo_id: RepoId::new(repo_id),
                path,
                blob_oid,
                distance,
            })
            .collect())
    }

    /// Upserts the latest searchable representation of an MR. The model is
    /// part of the identity so re-embedding during a model migration never
    /// compares vectors from different spaces.
    #[allow(clippy::too_many_arguments)] // one production call site per indexer; a params-struct would just move the same field count into a second type the caller still fills in by hand.
    pub async fn upsert_merge_request_embedding(
        &self,
        mr_id: Uuid,
        repo_id: RepoId,
        title: &str,
        description: &str,
        source_sha: Option<&str>,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let vector = pgvector::Vector::from(embedding.to_vec());
        sqlx::query(
            "INSERT INTO merge_request_embedding \
             (mr_id, repo_id, title, description, source_sha, model_id, embedding) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (mr_id, model_id) DO UPDATE SET repo_id = EXCLUDED.repo_id, title = EXCLUDED.title, description = EXCLUDED.description, source_sha = EXCLUDED.source_sha, embedding = EXCLUDED.embedding, created_at = now()",
        )
        .bind(mr_id)
        .bind(repo_id.as_uuid())
        .bind(title)
        .bind(description)
        .bind(source_sha)
        .bind(model_id)
        .bind(vector)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store a Merge Request embedding: {e}")))?;
        self.record_projection_coverage(
            PROJECTION_MERGE_REQUESTS,
            repo_id,
            &mr_id.to_string(),
            source_sha,
            None,
            model_id,
        )
        .await
    }

    /// Semantic nearest-neighbor search over MR title and description,
    /// scoped to one repository. Authorization belongs to the caller.
    /// Finds Merge Request embeddings of one repository; see `search_merge_requests_in`.
    pub async fn search_merge_requests(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticMergeRequestHit>> {
        self.search_merge_requests_in(&[repo_id], model_id, query_embedding, limit)
            .await
    }

    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_merge_requests_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticMergeRequestHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        let rows: Vec<(Uuid, Uuid, String, String, Option<String>, f64)> = sqlx::query_as(
            "SELECT repo_id, mr_id, title, description, source_sha, (embedding <=> $3) AS distance \
             FROM merge_request_embedding WHERE repo_id = ANY($1) AND model_id = $2 \
             ORDER BY embedding <=> $3 LIMIT $4",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to search Merge Request embeddings: {e}")))?;
        Ok(rows
            .into_iter()
            .map(
                |(repo_id, mr_id, title, description, source_sha, distance)| {
                    SemanticMergeRequestHit {
                        repo_id: RepoId::new(repo_id),
                        mr_id,
                        title,
                        description,
                        source_sha,
                        distance,
                    }
                },
            )
            .collect())
    }

    /// Stores the current projection of one OpenSpec requirement. The
    /// requirement row is content-addressed by the spec importer, while the
    /// model remains part of the vector identity for safe re-embedding.
    #[allow(clippy::too_many_arguments)] // one production call site per indexer; a params-struct would just move the same field count into a second type the caller still fills in by hand.
    pub async fn upsert_spec_requirement_embedding(
        &self,
        requirement_id: Uuid,
        repo_id: RepoId,
        capability_key: &str,
        requirement_key: &str,
        name: &str,
        text: &str,
        source_sha: &str,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let vector = pgvector::Vector::from(embedding.to_vec());
        sqlx::query(
            "INSERT INTO spec_requirement_embedding \
             (requirement_id, repo_id, capability_key, requirement_key, name, text, source_sha, model_id, embedding) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT (requirement_id, model_id) DO UPDATE SET repo_id = EXCLUDED.repo_id, capability_key = EXCLUDED.capability_key, requirement_key = EXCLUDED.requirement_key, name = EXCLUDED.name, text = EXCLUDED.text, source_sha = EXCLUDED.source_sha, embedding = EXCLUDED.embedding, created_at = now()",
        )
        .bind(requirement_id)
        .bind(repo_id.as_uuid())
        .bind(capability_key)
        .bind(requirement_key)
        .bind(name)
        .bind(text)
        .bind(source_sha)
        .bind(model_id)
        .bind(vector)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store an OpenSpec requirement embedding: {e}")))?;
        self.record_projection_coverage(
            PROJECTION_SPEC_REQUIREMENTS,
            repo_id,
            &requirement_id.to_string(),
            Some(source_sha),
            None,
            model_id,
        )
        .await
    }

    /// Finds OpenSpec requirements by meaning in one repository. ACL
    /// filtering is intentionally performed by the MCP caller.
    /// Finds OpenSpec requirement embeddings of one repository; see `search_spec_requirements_in`.
    pub async fn search_spec_requirements(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticSpecRequirementHit>> {
        self.search_spec_requirements_in(&[repo_id], model_id, query_embedding, limit)
            .await
    }

    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_spec_requirements_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticSpecRequirementHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        type SpecRow = (Uuid, Uuid, String, String, String, String, String, f64);
        let rows: Vec<SpecRow> = sqlx::query_as(
            "SELECT repo_id, requirement_id, capability_key, requirement_key, name, text, source_sha, \
                    (embedding <=> $3) AS distance \
             FROM spec_requirement_embedding WHERE repo_id = ANY($1) AND model_id = $2 \
             ORDER BY embedding <=> $3 LIMIT $4",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to search OpenSpec requirement embeddings: {e}")))?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    repo_id,
                    requirement_id,
                    capability_key,
                    requirement_key,
                    name,
                    text,
                    source_sha,
                    distance,
                )| SemanticSpecRequirementHit {
                    repo_id: RepoId::new(repo_id),
                    requirement_id,
                    capability_key,
                    requirement_key,
                    name,
                    text,
                    source_sha,
                    distance,
                },
            )
            .collect())
    }

    /// Stores the current architecture element projection. The internal
    /// element row id is stable across reimports when architecture.yaml
    /// carries a stable_id, and the model stays part of the vector identity.
    #[allow(clippy::too_many_arguments)] // one production call site per indexer; a params-struct would just move the same field count into a second type the caller still fills in by hand.
    pub async fn upsert_architecture_element_embedding(
        &self,
        element_id: Uuid,
        repo_id: RepoId,
        stable_id: Option<&str>,
        name: &str,
        kind: &str,
        source_sha: &str,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let vector = pgvector::Vector::from(embedding.to_vec());
        sqlx::query(
            "INSERT INTO architecture_element_embedding \
             (element_id, repo_id, stable_id, name, kind, source_sha, model_id, embedding) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (element_id, model_id) DO UPDATE SET repo_id = EXCLUDED.repo_id, stable_id = EXCLUDED.stable_id, name = EXCLUDED.name, kind = EXCLUDED.kind, source_sha = EXCLUDED.source_sha, embedding = EXCLUDED.embedding, created_at = now()",
        )
        .bind(element_id)
        .bind(repo_id.as_uuid())
        .bind(stable_id)
        .bind(name)
        .bind(kind)
        .bind(source_sha)
        .bind(model_id)
        .bind(vector)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store an architecture element embedding: {e}")))?;
        self.record_projection_coverage(
            PROJECTION_ARCHITECTURE_ELEMENTS,
            repo_id,
            &element_id.to_string(),
            Some(source_sha),
            None,
            model_id,
        )
        .await
    }

    /// Finds architecture model elements by meaning in one repository.
    /// Finds architecture element embeddings of one repository; see `search_architecture_elements_in`.
    pub async fn search_architecture_elements(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticArchitectureElementHit>> {
        self.search_architecture_elements_in(&[repo_id], model_id, query_embedding, limit)
            .await
    }

    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_architecture_elements_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticArchitectureElementHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        type ArchitectureRow = (Uuid, Uuid, Option<String>, String, String, String, f64);
        let rows: Vec<ArchitectureRow> = sqlx::query_as(
            "SELECT repo_id, element_id, stable_id, name, kind, source_sha, (embedding <=> $3) AS distance \
             FROM architecture_element_embedding WHERE repo_id = ANY($1) AND model_id = $2 \
             ORDER BY embedding <=> $3 LIMIT $4",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to search architecture element embeddings: {e}")))?;
        Ok(rows
            .into_iter()
            .map(
                |(repo_id, element_id, stable_id, name, kind, source_sha, distance)| {
                    SemanticArchitectureElementHit {
                        repo_id: RepoId::new(repo_id),
                        element_id,
                        stable_id,
                        name,
                        kind,
                        source_sha,
                        distance,
                    }
                },
            )
            .collect())
    }

    /// Stores an ADR-like decision record embedding. The source links remain
    /// ordinary platform facts, so a semantic hit can be followed to the
    /// exact commit or Merge Request that motivated the decision.
    #[allow(clippy::too_many_arguments)] // one production call site per indexer; a params-struct would just move the same field count into a second type the caller still fills in by hand.
    pub async fn upsert_decision_record_embedding(
        &self,
        decision_id: Uuid,
        repo_id: RepoId,
        title: &str,
        body: &str,
        commit_sha: Option<&str>,
        mr_id: Option<Uuid>,
        author_kind: &str,
        created_at: chrono::DateTime<chrono::Utc>,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let vector = pgvector::Vector::from(embedding.to_vec());
        sqlx::query(
            "INSERT INTO decision_record_embedding \
             (decision_id, repo_id, title, body, commit_sha, mr_id, author_kind, created_at, model_id, embedding) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT (decision_id, model_id) DO UPDATE SET repo_id = EXCLUDED.repo_id, title = EXCLUDED.title, body = EXCLUDED.body, commit_sha = EXCLUDED.commit_sha, mr_id = EXCLUDED.mr_id, author_kind = EXCLUDED.author_kind, created_at = EXCLUDED.created_at, embedding = EXCLUDED.embedding",
        )
        .bind(decision_id)
        .bind(repo_id.as_uuid())
        .bind(title)
        .bind(body)
        .bind(commit_sha)
        .bind(mr_id)
        .bind(author_kind)
        .bind(created_at)
        .bind(model_id)
        .bind(vector)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store a decision record embedding: {e}")))?;
        self.record_projection_coverage(
            PROJECTION_DECISIONS,
            repo_id,
            &decision_id.to_string(),
            commit_sha,
            None,
            model_id,
        )
        .await
    }

    /// Finds ADR-like decisions by meaning in one repository.
    /// Finds decision record embeddings of one repository; see `search_decision_records_in`.
    pub async fn search_decision_records(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticDecisionRecordHit>> {
        self.search_decision_records_in(&[repo_id], model_id, query_embedding, limit)
            .await
    }

    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_decision_records_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticDecisionRecordHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        type DecisionRow = (
            Uuid,
            Uuid,
            String,
            String,
            Option<String>,
            Option<Uuid>,
            String,
            chrono::DateTime<chrono::Utc>,
            f64,
        );
        let rows: Vec<DecisionRow> = sqlx::query_as(
            "SELECT repo_id, decision_id, title, body, commit_sha, mr_id, author_kind, created_at, (embedding <=> $3) AS distance \
             FROM decision_record_embedding WHERE repo_id = ANY($1) AND model_id = $2 \
             ORDER BY embedding <=> $3 LIMIT $4",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to search decision record embeddings: {e}")))?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    repo_id,
                    decision_id,
                    title,
                    body,
                    commit_sha,
                    mr_id,
                    author_kind,
                    created_at,
                    distance,
                )| SemanticDecisionRecordHit {
                    repo_id: RepoId::new(repo_id),
                    decision_id,
                    title,
                    body,
                    commit_sha,
                    mr_id,
                    author_kind,
                    created_at,
                    distance,
                },
            )
            .collect())
    }
}

#[async_trait]
impl VectorIndex for PgVectorIndex {
    async fn upsert_commit_embedding(
        &self,
        repo_id: RepoId,
        sha: &str,
        model_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let vector = pgvector::Vector::from(embedding.to_vec());
        sqlx::query(
            "INSERT INTO commit_embedding (repo_id, sha, model_id, embedding) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (repo_id, sha, model_id) DO UPDATE SET embedding = EXCLUDED.embedding",
        )
        .bind(repo_id.as_uuid())
        .bind(sha)
        .bind(model_id)
        .bind(vector)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to store a commit embedding: {e}")))?;
        self.record_projection_coverage(PROJECTION_COMMITS, repo_id, sha, Some(sha), None, model_id)
            .await
    }

    async fn search_commits(
        &self,
        repo_id: RepoId,
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticHit>> {
        self.search_commits_in(&[repo_id], model_id, query_embedding, limit)
            .await
    }
}

impl PgVectorIndex {
    /// The same search over several repositories in one query: the caller passes only the repositories it may read,
    /// and the repository filter and the `LIMIT` are in the same SQL, so a repository outside the list never competes for a place.
    pub async fn search_commits_in(
        &self,
        repo_ids: &[RepoId],
        model_id: &str,
        query_embedding: &[f32],
        limit: i64,
    ) -> Result<Vec<SemanticHit>> {
        let vector = pgvector::Vector::from(query_embedding.to_vec());
        // NF-3: `model_id = $2` is a post-filter over the HNSW ANN scan
        // (pgvector's HNSW indexes `embedding` alone, not `(embedding,
        // model_id)`) -- correct and cheap at today's corpus size; see
        // the migration's own comment (`0031-commit-embedding-model-id.sql`)
        // for why this is deliberate, not an oversight.
        let rows: Vec<(Uuid, String, f64)> = sqlx::query_as(
            "SELECT repo_id, sha, (embedding <=> $3) AS distance FROM commit_embedding \
             WHERE repo_id = ANY($1) AND model_id = $2 ORDER BY embedding <=> $3 LIMIT $4",
        )
        .bind(repo_ids.iter().map(|id| id.as_uuid()).collect::<Vec<_>>())
        .bind(model_id)
        .bind(vector)
        .bind(limit)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to search commit embeddings: {e}")))?;
        Ok(rows
            .into_iter()
            .map(|(repo_id, sha, distance)| SemanticHit {
                repo_id: RepoId::new(repo_id),
                sha,
                distance,
            })
            .collect())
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
        [start_line, start_char, end_char] => {
            Some((*start_line, *start_char, *start_line, *end_char))
        }
        [start_line, start_char, end_line, end_char] => {
            Some((*start_line, *start_char, *end_line, *end_char))
        }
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
        index
            .write_to_bytes()
            .expect("a freshly built Index should always serialize")
    }

    #[tokio::test]
    async fn index_scip_bytes_stores_both_the_definition_and_the_reference() {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_id = make_repo(&pool).await;

        let stored = intel
            .index_scip_bytes(repo_id, "abc123", &fixture_scip_bytes())
            .await
            .unwrap();
        assert_eq!(
            stored, 2,
            "expected both the definition and the reference occurrence to be stored"
        );

        let all = intel
            .find_occurrences(repo_id, "Widget", false)
            .await
            .unwrap();
        assert_eq!(
            all.len(),
            2,
            "the display_name ILIKE fallback should find both occurrences of the symbol it names"
        );

        let defs_only = intel
            .find_occurrences(repo_id, "Widget", true)
            .await
            .unwrap();
        assert_eq!(defs_only.len(), 1);
        assert!(defs_only[0].is_definition);
        assert_eq!(defs_only[0].start_line, 10);
        assert_eq!(
            defs_only[0].end_line, 10,
            "a 3-element range's end line must be inferred equal to the start line"
        );

        let exact_symbol = intel
            .find_occurrences(repo_id, "rust-analyzer cargo fixture 0.0.0 Widget#", false)
            .await
            .unwrap();
        assert_eq!(
            exact_symbol.len(),
            2,
            "an exact SCIP symbol string should match both occurrences directly, no ILIKE needed"
        );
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

        intel
            .index_scip_bytes(repo_id, "abc123", &fixture_scip_bytes())
            .await
            .unwrap();
        intel
            .index_scip_bytes(repo_id, "abc123", &fixture_scip_bytes())
            .await
            .unwrap();

        let all = intel
            .find_occurrences(repo_id, "Widget", false)
            .await
            .unwrap();
        assert_eq!(
            all.len(),
            2,
            "re-indexing the same commit must not accumulate duplicate rows"
        );
    }

    /// Task 8d-4b: unlike `find_occurrences`, no query string narrows the
    /// result -- both the definition and the reference come back, and a
    /// second commit's own occurrences are excluded even though they
    /// share the same repo and symbol.
    #[tokio::test]
    async fn list_occurrences_for_commit_returns_everything_for_that_commit_only() {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_id = make_repo(&pool).await;

        intel
            .index_scip_bytes(repo_id, "sha-a", &fixture_scip_bytes())
            .await
            .unwrap();
        intel
            .index_scip_bytes(repo_id, "sha-b", &fixture_scip_bytes())
            .await
            .unwrap();

        let for_a = intel
            .list_occurrences_for_commit(repo_id, "sha-a")
            .await
            .unwrap();
        assert_eq!(
            for_a.len(),
            2,
            "both the definition and the reference occurrence for sha-a should come back, unfiltered"
        );
        assert!(for_a.iter().any(|o| o.is_definition));
        assert!(for_a.iter().any(|o| !o.is_definition));

        let for_missing = intel
            .list_occurrences_for_commit(repo_id, "sha-nonexistent")
            .await
            .unwrap();
        assert_eq!(
            for_missing,
            vec![],
            "an unindexed commit has no occurrences, not an error"
        );
    }

    fn fixture_scip_bytes_with_path(relative_path: &str) -> Vec<u8> {
        let mut occ = ScipOccurrence::new();
        occ.range = vec![1, 0, 1];
        occ.symbol = "rust-analyzer cargo fixture 0.0.0 Widget#".to_string();
        occ.symbol_roles = SymbolRole::Definition as i32;

        let mut doc = Document::new();
        doc.relative_path = relative_path.to_string();
        doc.occurrences = vec![occ];

        let mut index = Index::new();
        index.documents = vec![doc];
        index
            .write_to_bytes()
            .expect("a freshly built Index should always serialize")
    }

    /// `S-25`, plan §10.14: an absolute path or a `..` segment in an
    /// uploaded index's own `relative_path` is refused outright, and a
    /// prior good index must survive the rejected upload untouched --
    /// checked directly, not assumed from "the whole call returned
    /// `Err`, so presumably nothing was written."
    #[tokio::test]
    async fn an_absolute_path_or_dot_dot_in_an_uploaded_index_is_refused_and_leaves_the_previous_index_intact()
     {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_id = make_repo(&pool).await;

        intel
            .index_scip_bytes(repo_id, "good-sha", &fixture_scip_bytes())
            .await
            .unwrap();

        for bad_path in ["/etc/passwd", "../../etc/passwd", "src/../../secret.rs"] {
            let err = intel
                .index_scip_bytes(repo_id, "good-sha", &fixture_scip_bytes_with_path(bad_path))
                .await
                .unwrap_err();
            assert!(
                matches!(err, Error::InvalidInput(_)),
                "{bad_path:?}: {err:?}"
            );
        }

        let all = intel
            .find_occurrences(repo_id, "Widget", false)
            .await
            .unwrap();
        assert_eq!(
            all.len(),
            2,
            "the previous good index must be untouched by every rejected upload"
        );
    }

    #[tokio::test]
    async fn occurrences_are_scoped_to_their_own_repo() {
        let pool = test_support::ephemeral_db_pool().await;
        let intel = CodeIntelIndex::new(pool.clone());
        let repo_a = make_repo(&pool).await;
        let repo_b = make_repo(&pool).await;

        intel
            .index_scip_bytes(repo_a, "abc123", &fixture_scip_bytes())
            .await
            .unwrap();

        let in_b = intel
            .find_occurrences(repo_b, "Widget", false)
            .await
            .unwrap();
        assert!(
            in_b.is_empty(),
            "an occurrence indexed for repo_a must never show up when querying repo_b"
        );
    }

    mod rationale_graph {
        use super::*;
        use metadata::{
            MergeRequestRepository, MrReviewRepository, PostgresCommitIndexRepository,
            PostgresMergeRequestRepository, PostgresMrReviewRepository,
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
            g.create_decision_record(
                Uuid::new_v4(),
                repo_id,
                "Why this shape",
                "because X",
                "alice",
                Some(&sha),
                None,
                "human",
                None,
            )
            .await
            .unwrap();

            let bundle = g.rationale_for_commit(repo_id, &sha).await.unwrap();
            assert_eq!(bundle.commit.map(|c| c.sha), Some(sha));
            assert_eq!(bundle.decision_records.len(), 1);
            assert_eq!(bundle.decision_records[0].title, "Why this shape");
            assert_eq!(
                bundle.merge_request, None,
                "a commit that was never a merge commit must resolve no MR"
            );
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

            let mr = mr_repo
                .create(
                    Uuid::new_v4(),
                    target,
                    "main",
                    source,
                    "feature",
                    "Add widget",
                    "desc",
                    "alice",
                    false,
                    None,
                )
                .await
                .unwrap();
            let merge_sha = Oid::new("f".repeat(40)).unwrap();
            mr_repo.merge_into(mr.id, merge_sha.clone()).await.unwrap();
            review_repo
                .submit_review(
                    Uuid::new_v4(),
                    mr.id,
                    "bob",
                    ReviewState::Approved,
                    metadata::ReviewAuthorKind::Human,
                    None,
                )
                .await
                .unwrap();
            task_repo
                .upsert_reference(Uuid::new_v4(), target, &merge_sha, "ACME-42", "acme")
                .await
                .unwrap();
            g.create_decision_record(
                Uuid::new_v4(),
                target,
                "Commit-level rationale",
                "why this diff",
                "alice",
                Some(&merge_sha),
                None,
                "human",
                None,
            )
            .await
            .unwrap();
            // NF-4: a real agent-authored decision, with a real
            // self-reported confidence, threaded through and round-tripped
            // below -- proves both new columns, not just that the call
            // compiles with them present.
            g.create_decision_record(
                Uuid::new_v4(),
                target,
                "MR-level rationale",
                "why we approached it this way",
                "alice",
                None,
                Some(mr.id),
                "agent",
                Some(0.8),
            )
            .await
            .unwrap();

            let bundle = g.rationale_for_commit(target, &merge_sha).await.unwrap();
            assert_eq!(
                bundle.merge_request.map(|m| m.id),
                Some(mr.id),
                "a real merge commit must resolve the MR it came through"
            );
            assert_eq!(bundle.mr_reviews.len(), 1);
            assert_eq!(bundle.mr_reviews[0].reviewer_subject, "bob");
            assert_eq!(
                bundle.decision_records.len(),
                1,
                "only the sha-attached record, not the MR-attached one"
            );
            assert_eq!(bundle.decision_records[0].title, "Commit-level rationale");
            assert_eq!(bundle.decision_records[0].author_kind, "human");
            assert_eq!(
                bundle.mr_decision_records.len(),
                1,
                "only the MR-attached record, not the sha-attached one"
            );
            assert_eq!(bundle.mr_decision_records[0].title, "MR-level rationale");
            assert_eq!(bundle.mr_decision_records[0].author_kind, "agent");
            assert_eq!(bundle.mr_decision_records[0].confidence, Some(0.8));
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

            let err = g
                .create_decision_record(
                    Uuid::new_v4(),
                    repo_id,
                    "orphan",
                    "body",
                    "alice",
                    None,
                    None,
                    "human",
                    None,
                )
                .await
                .unwrap_err();
            assert!(matches!(err, Error::InvalidInput(_)));
        }
    }

    mod semantic_index {
        use super::*;

        /// Tests use an explicitly provisioned local bundle. They never
        /// create or populate a fastembed cache, and the real inference
        /// tests are run with `--ignored` in the isolated verification when
        /// the operator supplies `APP_EMBEDDING_MODEL_DIR`.
        fn test_model_dir() -> Option<std::path::PathBuf> {
            let dir = std::env::var_os("APP_EMBEDDING_MODEL_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("../../target/fastembed-test-cache")
                });
            let required = [
                "tokenizer.json",
                "config.json",
                "special_tokens_map.json",
                "tokenizer_config.json",
            ];
            let onnx = dir.join("onnx/model.onnx").is_file() || dir.join("model.onnx").is_file();
            (onnx && required.iter().all(|file| dir.join(file).is_file())).then_some(dir)
        }

        #[test]
        fn fast_embed_embedder_rejects_missing_local_bundle_without_network_fallback() {
            let missing = std::env::temp_dir().join(format!(
                "egp-missing-embedding-model-{}",
                std::process::id()
            ));
            // Not `.expect_err(...)`: that requires the `Ok` type (here
            // `FastEmbedEmbedder`, whose fields wrap `fastembed`/`ort`
            // types that don't implement `Debug`) to be `Debug` too, since
            // it has to be able to print an unexpected `Ok` in its own
            // panic message.
            let error = match FastEmbedEmbedder::new(missing) {
                Err(e) => e,
                Ok(_) => panic!("a missing bundle must fail before model initialization"),
            };
            let message = format!("{error:?}");
            assert!(message.contains("embedding model bundle is incomplete"));
            assert!(message.contains("the ONNX model"));
        }

        /// Real model, real inference, no mocking -- confirms the exact
        /// contract callers (the semantic indexer, the MCP search tool)
        /// depend on: a fixed 384-dim output, and semantically different
        /// input actually produces different vectors (not, say, a
        /// constant placeholder).
        ///
        /// `openspec/changes/offline-embedding-model-bundle` task 1.5
        /// (isolated-environment verification, recorded 2026-09-06): run
        /// with `--ignored` against a real, complete `multilingual-e5-small`
        /// bundle (`onnx/model.onnx` + the four tokenizer files) with
        /// `HTTP_PROXY`/`HTTPS_PROXY` pointed at an address nothing listens
        /// on, so any accidental network attempt fails fast instead of
        /// silently succeeding against a real host. Passed in 1.36s --
        /// consistent with `load_local_embedding_model`'s own code path
        /// (`std::fs::read` for every bundle file, `fastembed::
        /// UserDefinedEmbeddingModel`/`try_new_from_user_defined`), which
        /// has no reachable network call at all, unlike fastembed's own
        /// Hugging-Face-backed constructor this bundle deliberately never
        /// calls.
        #[tokio::test]
        #[ignore = "requires an explicitly provisioned offline model bundle"]
        async fn fast_embed_embedder_produces_real_384_dim_vectors_that_distinguish_different_sentences()
         {
            let embedder = FastEmbedEmbedder::new(
                test_model_dir().expect("set APP_EMBEDDING_MODEL_DIR to run real inference"),
            )
            .unwrap();
            assert_eq!(embedder.dimensions(), 384);

            let texts = vec![
                "fix a null pointer bug in the authentication middleware".to_string(),
                "add support for exporting reports as PDF".to_string(),
            ];
            let vectors = embedder.embed(&texts).await.unwrap();
            assert_eq!(vectors.len(), 2);
            assert_eq!(vectors[0].len(), 384);
            assert_eq!(vectors[1].len(), 384);
            assert_ne!(
                vectors[0], vectors[1],
                "two unrelated sentences must not embed to the same vector"
            );
        }

        /// NF-38's own named red-first test: confirmed failing against the
        /// original `BAAI/bge-small-en-v1.5` model (an English-only model
        /// has no real basis to place a Russian query nearer a Russian
        /// commit message than an unrelated English one -- Russian text is
        /// mostly out-of-vocabulary noise to it), now green against
        /// `intfloat/multilingual-e5-small` (NF-38's real §5.1-decided
        /// swap, 100+ languages including Russian). Real model, real
        /// inference -- not a synthetic vector, unlike
        /// `pg_vector_index_upsert_then_search_finds_the_real_nearest_neighbor_first`
        /// below, which deliberately stays decoupled from any real model's
        /// output; this test is exactly about what a real model produces.
        #[tokio::test]
        #[ignore = "requires an explicitly provisioned offline model bundle"]
        async fn a_russian_query_is_nearer_its_own_russian_commit_message_than_an_unrelated_english_one()
         {
            let embedder = FastEmbedEmbedder::new(
                test_model_dir().expect("set APP_EMBEDDING_MODEL_DIR to run real inference"),
            )
            .unwrap();

            let russian_query = "исправление ошибки авторизации".to_string();
            let russian_commit_message =
                "исправлена ошибка null pointer в middleware авторизации".to_string();
            let unrelated_english_commit_message =
                "add support for exporting reports as PDF".to_string();

            let vectors = embedder
                .embed(&[
                    russian_query,
                    russian_commit_message,
                    unrelated_english_commit_message,
                ])
                .await
                .unwrap();
            let (query_vec, russian_vec, english_vec) = (&vectors[0], &vectors[1], &vectors[2]);

            let distance_to_russian = cosine_distance(query_vec, russian_vec);
            let distance_to_english = cosine_distance(query_vec, english_vec);
            assert!(
                distance_to_russian < distance_to_english,
                "a Russian query should be a nearer neighbor to its own-language, on-topic commit message than to an unrelated English one: distance_to_russian={distance_to_russian}, distance_to_english={distance_to_english}"
            );
        }

        fn cosine_distance(a: &[f32], b: &[f32]) -> f64 {
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
            let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
            1.0 - (dot / (norm_a * norm_b)) as f64
        }

        /// `PgVectorIndex` proven on its own real, synthetic vectors --
        /// deliberately decoupled from `FastEmbedEmbedder`'s own output,
        /// so this test's pass/fail is about the SQL/index logic, not
        /// about what a real embedding model happens to produce.
        #[tokio::test]
        async fn pg_vector_index_upsert_then_search_finds_the_real_nearest_neighbor_first() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let index = PgVectorIndex::new(pool.clone());

            // Three real 384-dim vectors: "near" is close to the query,
            // "far" is not, "other_repo" is close too but belongs to a
            // different repository -- proves both the ranking and the
            // repo_id scoping in one real search.
            let mut near = vec![0.0_f32; 384];
            near[0] = 1.0;
            let mut close_but_not_closest = vec![0.0_f32; 384];
            close_but_not_closest[0] = 0.9;
            close_but_not_closest[1] = 0.1;
            let mut far = vec![0.0_f32; 384];
            far[383] = 1.0;

            index
                .upsert_commit_embedding(repo_id, "near-sha", "test-model", &near)
                .await
                .unwrap();
            index
                .upsert_commit_embedding(repo_id, "close-sha", "test-model", &close_but_not_closest)
                .await
                .unwrap();
            index
                .upsert_commit_embedding(repo_id, "far-sha", "test-model", &far)
                .await
                .unwrap();

            let other_repo = make_repo(&pool).await;
            index
                .upsert_commit_embedding(other_repo, "other-repo-near-sha", "test-model", &near)
                .await
                .unwrap();

            let query = near.clone();
            let hits = index
                .search_commits(repo_id, "test-model", &query, 10)
                .await
                .unwrap();

            assert_eq!(
                hits.len(),
                3,
                "must not include the other repository's own row, got {hits:?}"
            );
            assert_eq!(
                hits[0].sha, "near-sha",
                "the identical vector must rank first, got {hits:?}"
            );
            assert!(
                hits[0].distance < 0.0001,
                "an identical vector's cosine distance should be ~0, got {}",
                hits[0].distance
            );
            assert_eq!(hits[1].sha, "close-sha");
            assert_eq!(hits[2].sha, "far-sha");
            assert!(
                hits[0].distance < hits[1].distance && hits[1].distance < hits[2].distance,
                "distances must be ascending, got {hits:?}"
            );

            // Sanity-check the query's own real pgvector distance against
            // a hand-computed cosine distance for the identical case --
            // proves `<=>` really is cosine distance, not silently L2.
            let expected = cosine_distance(&near, &near);
            assert!((hits[0].distance - expected).abs() < 0.0001);
        }

        /// A redelivered event (Kafka's own at-least-once contract) must
        /// overwrite, not duplicate or error -- the same upsert
        /// tolerance `commit_index`'s own `ON CONFLICT` already has.
        #[tokio::test]
        async fn upsert_commit_embedding_on_the_same_sha_twice_overwrites_not_duplicates() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let index = PgVectorIndex::new(pool.clone());

            let mut first = vec![0.0_f32; 384];
            first[0] = 1.0;
            index
                .upsert_commit_embedding(repo_id, "sha1", "test-model", &first)
                .await
                .unwrap();

            let mut second = vec![0.0_f32; 384];
            second[1] = 1.0;
            index
                .upsert_commit_embedding(repo_id, "sha1", "test-model", &second)
                .await
                .unwrap();

            let hits = index
                .search_commits(repo_id, "test-model", &second, 10)
                .await
                .unwrap();
            assert_eq!(
                hits.len(),
                1,
                "re-embedding the same sha must overwrite, not add a second row, got {hits:?}"
            );
            assert!(
                hits[0].distance < 0.0001,
                "the stored vector must be the second (latest) one, got {hits:?}"
            );
        }

        /// NF-3's own real correctness requirement, red-first: two
        /// models' vectors for the *same* `(repo_id, sha)` must coexist
        /// (the whole point of widening the primary key to include
        /// `model_id`), and a search under one model must never surface
        /// the other model's row -- a mixed-model result would be
        /// silently meaningless cross-model cosine distances.
        #[tokio::test]
        async fn a_search_never_returns_a_hit_embedded_by_a_different_model() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let index = PgVectorIndex::new(pool.clone());

            let mut model_a_vector = vec![0.0_f32; 384];
            model_a_vector[0] = 1.0;
            let mut model_b_vector = vec![0.0_f32; 384];
            model_b_vector[1] = 1.0;

            // Same repo_id, same sha, two different models -- must both
            // land as real, separate rows, not one overwriting the other.
            index
                .upsert_commit_embedding(repo_id, "shared-sha", "model-a", &model_a_vector)
                .await
                .unwrap();
            index
                .upsert_commit_embedding(repo_id, "shared-sha", "model-b", &model_b_vector)
                .await
                .unwrap();

            let hits_a = index
                .search_commits(repo_id, "model-a", &model_a_vector, 10)
                .await
                .unwrap();
            assert_eq!(
                hits_a.len(),
                1,
                "model-a's own search must see exactly its own row, got {hits_a:?}"
            );
            assert_eq!(hits_a[0].sha, "shared-sha");
            assert!(
                hits_a[0].distance < 0.0001,
                "model-a's query against its own identical vector should be ~0, got {}",
                hits_a[0].distance
            );

            let hits_b = index
                .search_commits(repo_id, "model-b", &model_b_vector, 10)
                .await
                .unwrap();
            assert_eq!(
                hits_b.len(),
                1,
                "model-b's own search must see exactly its own row, not model-a's, got {hits_b:?}"
            );
            assert_eq!(hits_b[0].sha, "shared-sha");
            assert!(
                hits_b[0].distance < 0.0001,
                "model-b's query against its own identical vector should be ~0, got {}",
                hits_b[0].distance
            );

            // The decisive cross-model check: searching under model-a
            // with model-b's own vector must not somehow surface
            // model-b's row (proves the filter is a real WHERE clause,
            // not merely "the closest row across everything happens to
            // be right").
            let cross = index
                .search_commits(repo_id, "model-a", &model_b_vector, 10)
                .await
                .unwrap();
            assert_eq!(
                cross.len(),
                1,
                "model-a's own vector space must still only contain model-a's row, got {cross:?}"
            );
            assert_eq!(cross[0].sha, "shared-sha");
        }

        fn axis(index: usize) -> Vec<f32> {
            let mut vector = vec![0.0f32; EMBEDDING_DIMENSIONS];
            vector[index] = 1.0;
            vector
        }

        fn window(start: i32, end: i32, preview: &str, embedding: Vec<f32>) -> CodeChunkRow {
            CodeChunkRow {
                start_line: start,
                end_line: end,
                preview: preview.to_owned(),
                is_test: false,
                embedding,
            }
        }

        /// The windows of a source file: stored whole and replaced whole (a shorter file keeps no tail of the
        /// longer one), found by the nearest vector with their line ranges, at most so many per file, kept apart
        /// by model, and removed with the file and with the repository.
        #[tokio::test]
        async fn code_chunks_are_replaced_whole_searched_by_meaning_capped_per_file_and_cleaned_up()
        {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let index = PgVectorIndex::new(pool);
            let near_zero = {
                let mut v = axis(0);
                v[7] = 0.2;
                v
            };
            index
                .replace_code_chunks(
                    repo_id,
                    "src/a.rs",
                    "tip-1",
                    "blob-a1",
                    "model-a",
                    &[
                        window(1, 40, "fn first()", axis(0)),
                        window(36, 80, "fn second()", near_zero.clone()),
                        window(76, 120, "fn third()", axis(2)),
                    ],
                )
                .await
                .unwrap();
            index
                .replace_code_chunks(
                    repo_id,
                    "src/b.rs",
                    "tip-1",
                    "blob-b1",
                    "model-a",
                    &[window(1, 30, "fn other()", axis(1))],
                )
                .await
                .unwrap();

            let hits = index
                .search_code_chunks(repo_id, "model-a", &axis(0), 10, 2, true)
                .await
                .unwrap();
            let found: Vec<(&str, i32, i32)> = hits
                .iter()
                .map(|h| (h.path.as_str(), h.start_line, h.end_line))
                .collect();
            assert_eq!(
                &found[..2],
                &[("src/a.rs", 1, 40), ("src/a.rs", 36, 80)],
                "nearest first, with the lines of the window: {hits:?}"
            );
            assert_eq!(
                (hits[0].preview.as_str(), hits[0].blob_oid.as_str()),
                ("fn first()", "blob-a1")
            );
            assert!(
                hits[0].distance < 0.0001 && hits[1].distance < hits[2].distance,
                "ascending distance: {hits:?}"
            );

            // Test code is left out unless asked for.
            index
                .replace_code_chunks(
                    repo_id,
                    "tests/it.rs",
                    "tip-1",
                    "blob-t1",
                    "model-a",
                    &[CodeChunkRow {
                        is_test: true,
                        ..window(1, 20, "fn a_test()", axis(0))
                    }],
                )
                .await
                .unwrap();
            let without_tests = index
                .search_code_chunks(repo_id, "model-a", &axis(0), 10, 2, false)
                .await
                .unwrap();
            assert!(
                without_tests
                    .iter()
                    .all(|h| h.path != "tests/it.rs" && !h.is_test),
                "a window of test code is left out by default: {without_tests:?}"
            );
            let with_tests = index
                .search_code_chunks(repo_id, "model-a", &axis(0), 10, 2, true)
                .await
                .unwrap();
            assert!(
                with_tests
                    .iter()
                    .any(|h| h.path == "tests/it.rs" && h.is_test),
                "and found when asked: {with_tests:?}"
            );
            index
                .delete_code_chunks(repo_id, "tests/it.rs")
                .await
                .unwrap();

            let capped = index
                .search_code_chunks(repo_id, "model-a", &axis(0), 10, 1, true)
                .await
                .unwrap();
            assert_eq!(
                capped.iter().filter(|h| h.path == "src/a.rs").count(),
                1,
                "one window per file when asked: {capped:?}"
            );
            assert!(
                capped.iter().any(|h| h.path == "src/b.rs"),
                "another file gets its place: {capped:?}"
            );
            assert_eq!(
                index
                    .search_code_chunks(repo_id, "model-a", &axis(0), 1, 2, true)
                    .await
                    .unwrap()
                    .len(),
                1,
                "the limit holds"
            );

            assert!(
                index
                    .search_code_chunks(repo_id, "model-b", &axis(0), 10, 2, true)
                    .await
                    .unwrap()
                    .is_empty(),
                "another model's space has none of these"
            );
            assert_eq!(
                index
                    .code_chunk_coverage_snapshot(repo_id, "model-a")
                    .await
                    .unwrap()
                    .get("src/a.rs")
                    .map(String::as_str),
                Some("blob-a1")
            );
            assert!(
                index
                    .code_chunk_coverage_snapshot(repo_id, "model-b")
                    .await
                    .unwrap()
                    .is_empty()
            );

            // The file changes and gets shorter: one window, no tail of the old three.
            index
                .replace_code_chunks(
                    repo_id,
                    "src/a.rs",
                    "tip-2",
                    "blob-a2",
                    "model-a",
                    &[window(1, 10, "fn only()", axis(5))],
                )
                .await
                .unwrap();
            let after = index
                .search_code_chunks(repo_id, "model-a", &axis(2), 10, 5, true)
                .await
                .unwrap();
            assert!(
                after
                    .iter()
                    .all(|h| h.path != "src/a.rs" || h.preview == "fn only()"),
                "a window of the old version is left: {after:?}"
            );
            assert_eq!(
                index
                    .code_chunk_coverage_snapshot(repo_id, "model-a")
                    .await
                    .unwrap()
                    .get("src/a.rs")
                    .map(String::as_str),
                Some("blob-a2"),
                "coverage follows the new blob"
            );
            let (windows,): (i64,) = sqlx::query_as("SELECT count(*) FROM code_chunk_embedding WHERE repo_id = $1 AND path = 'src/a.rs'").bind(repo_id.as_uuid()).fetch_one(&index.db_pool).await.unwrap();
            assert_eq!(windows, 1);

            index.delete_code_chunks(repo_id, "src/a.rs").await.unwrap();
            assert!(
                index
                    .search_code_chunks(repo_id, "model-a", &axis(5), 10, 5, true)
                    .await
                    .unwrap()
                    .iter()
                    .all(|h| h.path != "src/a.rs")
            );
            assert!(
                !index
                    .code_chunk_coverage_snapshot(repo_id, "model-a")
                    .await
                    .unwrap()
                    .contains_key("src/a.rs"),
                "a deleted file is no longer covered"
            );
            assert!(
                index
                    .code_chunk_coverage_snapshot(repo_id, "model-a")
                    .await
                    .unwrap()
                    .contains_key("src/b.rs"),
                "another file's coverage stays"
            );

            index.delete_code_chunks_for_repo(repo_id).await.unwrap();
            assert!(
                index
                    .search_code_chunks(repo_id, "model-a", &axis(1), 10, 5, true)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }

        /// OpenSpec task 3.2: coverage is an explicit freshness record, not
        /// merely the presence of a vector row.  A restart may skip only the
        /// exact source/blob/model/schema identity that was recorded after a
        /// successful embedding.
        #[tokio::test]
        async fn semantic_projection_coverage_requires_the_exact_source_blob_and_model() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let index = PgVectorIndex::new(pool);

            index
                .record_projection_coverage(
                    PROJECTION_FILES,
                    repo_id,
                    "src/lib.rs",
                    Some("tip-a"),
                    Some("blob-a"),
                    "model-a",
                )
                .await
                .unwrap();
            assert!(
                index
                    .projection_is_current(
                        PROJECTION_FILES,
                        repo_id,
                        "src/lib.rs",
                        Some("tip-a"),
                        Some("blob-a"),
                        "model-a"
                    )
                    .await
                    .unwrap()
            );
            assert!(
                !index
                    .projection_is_current(
                        PROJECTION_FILES,
                        repo_id,
                        "src/lib.rs",
                        Some("tip-b"),
                        Some("blob-a"),
                        "model-a"
                    )
                    .await
                    .unwrap()
            );
            assert!(
                !index
                    .projection_is_current(
                        PROJECTION_FILES,
                        repo_id,
                        "src/lib.rs",
                        Some("tip-a"),
                        Some("blob-b"),
                        "model-a"
                    )
                    .await
                    .unwrap()
            );
            assert!(
                !index
                    .projection_is_current(
                        PROJECTION_FILES,
                        repo_id,
                        "src/lib.rs",
                        Some("tip-a"),
                        Some("blob-a"),
                        "model-b"
                    )
                    .await
                    .unwrap()
            );
        }

        /// `REQ-OPS-004`/`REQ-OPS-007`: the file-content freshness key is the
        /// blob oid, not the branch tip. A repository that received one
        /// unrelated commit must not re-embed every path it already covers on
        /// the next restart — which is exactly what the tip-sensitive
        /// `projection_is_current` above would make it do, since coverage is
        /// *recorded* with the tip in `source_sha`.
        #[tokio::test]
        async fn file_coverage_snapshot_survives_a_new_tip_but_not_new_content() {
            let pool = test_support::ephemeral_db_pool().await;
            let repo_id = make_repo(&pool).await;
            let index = PgVectorIndex::new(pool);

            // Recorded the way a real embedding pass records it: the tip that
            // happened to be current, plus the blob actually embedded.
            index
                .record_projection_coverage(
                    PROJECTION_FILES,
                    repo_id,
                    "src/lib.rs",
                    Some("tip-a"),
                    Some("blob-a"),
                    "model-a",
                )
                .await
                .unwrap();

            let covered = index
                .file_coverage_snapshot(repo_id, "model-a")
                .await
                .unwrap();
            assert_eq!(
                covered.get("src/lib.rs").map(String::as_str),
                Some("blob-a")
            );

            // The decisive assertion, and the whole reason this method exists
            // beside `projection_is_current`: the tip is not part of the key,
            // so a later commit anywhere in the repository leaves this path
            // covered. `projection_is_current` disagrees, deliberately, and
            // that disagreement is what cost a full re-embed per restart.
            assert!(
                !index
                    .projection_is_current(
                        PROJECTION_FILES,
                        repo_id,
                        "src/lib.rs",
                        Some("tip-b"),
                        Some("blob-a"),
                        "model-a"
                    )
                    .await
                    .unwrap(),
                "the strict whole-identity check is still tip-sensitive -- this test is only meaningful while that stays true"
            );

            // Real content change: the blob oid moves, so the snapshot no
            // longer matches and the file is re-embedded.
            index
                .record_projection_coverage(
                    PROJECTION_FILES,
                    repo_id,
                    "src/main.rs",
                    Some("tip-a"),
                    Some("blob-m1"),
                    "model-a",
                )
                .await
                .unwrap();
            let covered = index
                .file_coverage_snapshot(repo_id, "model-a")
                .await
                .unwrap();
            assert_ne!(
                covered.get("src/main.rs").map(String::as_str),
                Some("blob-m2"),
                "a changed blob must not read as covered"
            );

            // A different model has its own coverage; nothing leaks across.
            assert!(
                index
                    .file_coverage_snapshot(repo_id, "model-b")
                    .await
                    .unwrap()
                    .is_empty()
            );

            // Other projections' rows must not appear in the file snapshot,
            // since `entity_key` means something different in each of them.
            index
                .record_projection_coverage(
                    PROJECTION_DECISIONS,
                    repo_id,
                    "src/lib.rs",
                    Some("tip-a"),
                    Some("blob-a"),
                    "model-a",
                )
                .await
                .unwrap();
            assert_eq!(
                index
                    .file_coverage_snapshot(repo_id, "model-a")
                    .await
                    .unwrap()
                    .len(),
                2
            );
        }

        /// The number of token positions `fastembed` actually runs the model
        /// over, given the order passages reach it in.
        ///
        /// This mirrors the library's own arithmetic rather than guessing at
        /// it: `text_embedding/impl.rs` splits the slice with
        /// `texts.chunks(batch_size)` and allocates each chunk as
        /// `encoding_length * batch.len()`, where `encoding_length` is the
        /// longest encoding in that chunk because `common.rs` configures
        /// `PaddingStrategy::BatchLongest` with truncation at `max_length`
        /// (512 for this bundle). Everything past `max_length` is discarded
        /// by the tokenizer, so a longer passage costs no more than 512.
        fn padded_token_positions(
            passage_lengths: &[usize],
            batch_size: usize,
            max_length: usize,
        ) -> usize {
            passage_lengths
                .chunks(batch_size.max(1))
                .map(|chunk| {
                    chunk.len()
                        * chunk
                            .iter()
                            .map(|len| (*len).min(max_length))
                            .max()
                            .unwrap_or(0)
                })
                .sum()
        }

        /// What one planned chunk actually costs, and the total for a plan.
        fn plan_cost(texts: &[String], plan: &[Vec<usize>]) -> usize {
            plan.iter()
                .map(|chunk| {
                    let longest = chunk
                        .iter()
                        .filter_map(|index| texts.get(*index))
                        .map(|text| estimated_tokens(text))
                        .max()
                        .unwrap_or(0);
                    chunk.len() * longest
                })
                .sum()
        }

        /// The corpus shape a repository tree actually produces: a few long
        /// source files interleaved among many short ones (manifests,
        /// fixtures, READMEs). The dogfood instance's 513 repositories are
        /// overwhelmingly the latter, which is precisely the distribution
        /// that punishes count-based batching hardest.
        fn heterogeneous_corpus() -> Vec<String> {
            (0..64)
                .map(|index| {
                    if index % 8 == 0 {
                        "x".repeat(4_000)
                    } else {
                        "x".repeat(30)
                    }
                })
                .collect()
        }

        /// `REQ-OPS-008`, and the instrumental half of the 2026-09-06
        /// investigation's open padding question. Raising the batch size was
        /// measured to make backfill *slower*, and the proposed explanation
        /// was padding cost on length-heterogeneous batches. That explanation
        /// is not a guess about ONNX internals — it is arithmetic over
        /// `fastembed`'s own documented batching and padding, which
        /// `padded_token_positions` reproduces exactly.
        ///
        /// This test records all three data points, including the one that
        /// refuted the first attempt at a fix: sorting passages by length is
        /// a large improvement but still costs multiples of a batch of 1,
        /// because one chunk straddles the short/long boundary. Only
        /// budgeting the chunk by token positions removes the regression.
        #[test]
        fn only_a_token_budget_removes_the_padding_cost_that_made_a_larger_batch_slower() {
            let texts = heterogeneous_corpus();
            let lengths: Vec<usize> = texts.iter().map(|text| estimated_tokens(text)).collect();

            let batch_1 = padded_token_positions(&lengths, 1, EMBEDDING_MAX_SEQUENCE_TOKENS);
            let count_batched_32 =
                padded_token_positions(&lengths, 32, EMBEDDING_MAX_SEQUENCE_TOKENS);
            assert!(
                count_batched_32 > batch_1,
                "the live regression must reproduce in the cost model: a count-based batch of 32 cost {count_batched_32} positions vs {batch_1} at batch 1"
            );

            // Sorting alone -- the first fix attempted, kept here because its
            // failure is the reason the budget exists.
            let mut sorted = lengths.clone();
            sorted.sort_unstable();
            let sorted_only_32 = padded_token_positions(&sorted, 32, EMBEDDING_MAX_SEQUENCE_TOKENS);
            assert!(
                sorted_only_32 < count_batched_32,
                "sorting must help: {sorted_only_32} vs {count_batched_32}"
            );
            assert!(
                sorted_only_32 > batch_1,
                "sorting alone must NOT be enough ({sorted_only_32} vs {batch_1}) -- if this ever becomes false, the token budget's justification needs rechecking"
            );

            let budgeted_32 = plan_cost(&texts, &plan_inference_batches(&texts, 32));
            assert!(
                budgeted_32 <= batch_1,
                "a token-budgeted batch of 32 must not cost more than a batch of 1 ({budgeted_32} vs {batch_1}) -- this is the property that makes the knob safe to raise"
            );
        }

        /// The invariant the budget buys, and the one a count could never
        /// give: peak chunk size is bounded by the operator's setting
        /// regardless of how the corpus's lengths are distributed. This is
        /// what the doubled RSS at batch 32 was.
        #[test]
        fn no_planned_chunk_exceeds_its_token_budget() {
            let corpora = [
                heterogeneous_corpus(),
                (0..40).map(|_| "x".repeat(4_000)).collect(),
                (0..40).map(|_| "x".to_string()).collect(),
                (0..40).map(|index| "x".repeat(index * 97)).collect(),
            ];
            for batch_size in [1usize, 4, 32] {
                let budget = batch_size * EMBEDDING_MAX_SEQUENCE_TOKENS;
                for texts in &corpora {
                    for chunk in plan_inference_batches(texts, batch_size) {
                        let longest = chunk
                            .iter()
                            .filter_map(|index| texts.get(*index))
                            .map(|text| estimated_tokens(text))
                            .max()
                            .unwrap_or(0);
                        assert!(
                            chunk.len() * longest <= budget || chunk.len() == 1,
                            "chunk of {} x {longest} positions exceeds the {budget}-position budget at batch_size {batch_size}",
                            chunk.len()
                        );
                    }
                }
            }
        }

        /// Every passage must be planned into exactly one chunk. A passage
        /// dropped or duplicated here would silently mis-align the whole
        /// result, which no type in this path would catch.
        #[test]
        fn a_plan_covers_every_passage_exactly_once() {
            let texts = heterogeneous_corpus();
            for batch_size in [1usize, 4, 32] {
                let mut seen: Vec<usize> = plan_inference_batches(&texts, batch_size)
                    .into_iter()
                    .flatten()
                    .collect();
                seen.sort_unstable();
                assert_eq!(
                    seen,
                    (0..texts.len()).collect::<Vec<_>>(),
                    "plan at batch_size {batch_size} did not cover every passage once"
                );
            }
        }

        /// The default of 1 must not regress: it keeps the same 512-position
        /// ceiling one full-length passage always occupied, but short
        /// passages now share a chunk instead of taking one model call each.
        #[test]
        fn the_default_batch_size_packs_short_passages_without_raising_the_ceiling() {
            let texts: Vec<String> = (0..64).map(|_| "x".repeat(30)).collect();
            let plan = plan_inference_batches(&texts, 1);
            assert!(
                plan.len() < texts.len(),
                "short passages must share a chunk at the default, got {} chunks for {} passages",
                plan.len(),
                texts.len()
            );
            for chunk in &plan {
                let longest = chunk
                    .iter()
                    .filter_map(|index| texts.get(*index))
                    .map(|text| estimated_tokens(text))
                    .max()
                    .unwrap_or(0);
                assert!(
                    chunk.len() * longest <= EMBEDDING_MAX_SEQUENCE_TOKENS,
                    "the default's peak chunk must stay at one full-length sequence"
                );
            }
        }

        /// Reordering is an implementation detail of how the batch is fed to
        /// the model; every caller zips the result straight back onto its own
        /// input slice, so the caller's order must come back intact. A bug
        /// here would silently attach each file's embedding to a different
        /// file — corruption that no type would catch.
        #[test]
        fn length_grouping_is_undone_before_the_caller_sees_the_vectors() {
            let texts: Vec<String> = ["ccc", "a", "eeeee", "dddd", "bb"]
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            let order: Vec<usize> = plan_inference_batches(&texts, 1)
                .into_iter()
                .flatten()
                .collect();
            assert_eq!(
                order,
                vec![1, 4, 0, 3, 2],
                "passages must reach the model shortest-first"
            );

            // Tag each vector with the length of the passage it was computed
            // from, so a mis-restored order is detectable by value.
            let embedded: Vec<Vec<f32>> = order
                .iter()
                .filter_map(|index| texts.get(*index))
                .map(|text| vec![text.len() as f32])
                .collect();
            let restored = restore_caller_order(&order, embedded).unwrap();

            let restored_lengths: Vec<f32> = restored
                .iter()
                .filter_map(|vector| vector.first().copied())
                .collect();
            assert_eq!(
                restored_lengths,
                vec![3.0, 1.0, 5.0, 4.0, 2.0],
                "each vector must land back on its own passage"
            );
        }

        #[test]
        fn planning_handles_an_empty_batch_and_a_short_count() {
            assert!(plan_inference_batches(&[], 32).is_empty());
            assert!(restore_caller_order(&[], Vec::new()).unwrap().is_empty());
            // The model returning the wrong number of vectors is a real
            // failure mode callers already check for; it must not silently
            // produce a short, misaligned result here either.
            assert!(restore_caller_order(&[0, 1], vec![vec![1.0]]).is_err());
        }

        /// task 5.2 (`backfill-resource-budget-at-scale`, `design.md` §6.6):
        /// the structural half of "is the byte-based estimate sufficient" --
        /// no matter how wrong `ESTIMATED_BYTES_PER_TOKEN` is for a given
        /// text (a real tokenizer is not reachable from here to check
        /// against), a single passage's contribution to a chunk's budget can
        /// never exceed `EMBEDDING_MAX_SEQUENCE_TOKENS`, because the real
        /// tokenizer truncates there too (`common.rs`'s own
        /// `TruncationParams { max_length: 512 }`, this module's own doc
        /// above). The estimate can only make chunk *composition* wrong
        /// (packing more or fewer passages than an exact count would); it
        /// cannot make one passage's own worst-case cost exceed the ceiling
        /// every other test in this module already budgets against.
        #[test]
        fn estimated_tokens_never_exceeds_the_truncation_ceiling_no_matter_how_long_the_text() {
            assert_eq!(
                estimated_tokens(""),
                1,
                "even empty text occupies at least one position"
            );
            assert_eq!(estimated_tokens("x"), 1);
            assert_eq!(
                estimated_tokens(&"x".repeat(2_000)),
                EMBEDDING_MAX_SEQUENCE_TOKENS,
                "a text well past the ceiling must clamp to it, not just approach it"
            );
            assert_eq!(
                estimated_tokens(&"x".repeat(50_000_000)),
                EMBEDDING_MAX_SEQUENCE_TOKENS,
                "the clamp must hold regardless of how far past the ceiling the real text goes"
            );
        }

        /// The end-to-end form of `REQ-OPS-008`'s own scenario, against the
        /// real model rather than the cost model above. Ignored by default
        /// for the same reason every other real-inference test in this module
        /// is: it needs an explicitly provisioned offline bundle, which CI
        /// does not carry.
        ///
        /// Run for real on 2026-09-08 against the real `intfloat/
        /// multilingual-e5-small` ONNX bundle (four consecutive runs):
        /// batch=1 ≈ 846-854ms, batch=32 ≈ 890-947ms — a raised batch stayed
        /// within 5-12%, well inside the 20% tolerance below, not the
        /// doubled-RSS/195-second-stall regression the unbudgeted count-based
        /// batch produced live. This is the live confirmation the token
        /// budget was designed against, not just the cost-model arithmetic
        /// above — run it again before widening the documented safe range in
        /// `config.rs` beyond 32.
        #[tokio::test]
        #[ignore = "requires an explicitly provisioned offline model bundle"]
        async fn a_raised_batch_size_is_not_slower_than_the_default_on_a_heterogeneous_corpus() {
            let model_dir =
                test_model_dir().expect("set APP_EMBEDDING_MODEL_DIR to run real inference");
            let passages: Vec<String> = (0..64)
                .map(|index| {
                    if index % 8 == 0 {
                        "fn main() { println!(\"hello\"); }\n".repeat(120)
                    } else {
                        "# readme\n".to_string()
                    }
                })
                .collect();

            let single = FastEmbedEmbedder::new_with_options(model_dir.clone(), 4, 1).unwrap();
            let started = std::time::Instant::now();
            let baseline_vectors = single.embed(&passages).await.unwrap();
            let baseline = started.elapsed();

            let batched = FastEmbedEmbedder::new_with_options(model_dir, 4, 32).unwrap();
            let started = std::time::Instant::now();
            let batched_vectors = batched.embed(&passages).await.unwrap();
            let raised = started.elapsed();

            assert_eq!(baseline_vectors.len(), passages.len());
            assert_eq!(batched_vectors.len(), passages.len());
            assert!(
                raised <= baseline.mul_f32(1.2),
                "a batch of 32 must not be slower than a batch of 1 on a length-heterogeneous corpus: {raised:?} vs {baseline:?}"
            );
        }
    }
}
