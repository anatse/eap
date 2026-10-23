//! context-fabric REQ-CFB-005 and REQ-CFB-004: one query over the existing semantic indexes, with the caller's
//! access applied inside it.
//!
//! The store stands over the one `Embedder` and the one `PgVectorIndex` the seven `semantic_search_*` tools already
//! use. It adds no embedder and no vector store, and it does not call the tools: it asks the indexes directly.
//!
//! Access is decided once, before any SQL: a repository the caller cannot read is dropped from the query, and the
//! repositories left go into the same SQL as its repository filter (`repo_id = ANY(..)`), so a hit of an unreadable
//! repository neither comes back nor takes one of the `LIMIT` places of a readable one. A repository the caller
//! cannot read is also not named in the answer. The path scope of a grant is the one half that is applied to the
//! fetched window, for the two kinds that have a path (files and code), because a glob has no SQL form that is proven
//! equal to `path_glob_matches`: a narrow scope can therefore get fewer hits than `limit`, but never a hit outside
//! it. Whether the caller may use the tool at all (`tool_allowlist`) is for the route or the tool that calls the store.

use std::sync::Arc;

use async_trait::async_trait;
use auth::authz::{Action, Authorizer, Resource};
use auth::Claims;
use common::RepoId;
use intelligence::{
    Embedder, PgVectorIndex, SemanticArchitectureElementHit, SemanticCodeHit, SemanticDecisionRecordHit, SemanticFileHit, SemanticHit, SemanticMergeRequestHit, SemanticSpecRequirementHit,
};

use crate::{path_glob_matches, SEMANTIC_SEARCH_CODE_PER_FILE};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnowledgeKind {
    Commits,
    Files,
    Code,
    MergeRequests,
    Specifications,
    Architecture,
    Decisions,
}

#[derive(Debug, Clone)]
pub struct KnowledgeQuery {
    pub text: String,
    /// The repositories to look in. Those the caller cannot read are dropped, silently and without a trace in the answer.
    pub repo_ids: Vec<RepoId>,
    /// The indexes to ask. The answer lists the hits in this order.
    pub kinds: Vec<KnowledgeKind>,
    /// Hits per kind, over all the repositories together.
    pub limit: i64,
    pub include_tests: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KnowledgeHit {
    Commit(SemanticHit),
    File(SemanticFileHit),
    Code(SemanticCodeHit),
    MergeRequest(SemanticMergeRequestHit),
    Specification(SemanticSpecRequirementHit),
    Architecture(SemanticArchitectureElementHit),
    Decision(SemanticDecisionRecordHit),
}

impl KnowledgeHit {
    pub fn kind(&self) -> KnowledgeKind {
        match self {
            Self::Commit(_) => KnowledgeKind::Commits,
            Self::File(_) => KnowledgeKind::Files,
            Self::Code(_) => KnowledgeKind::Code,
            Self::MergeRequest(_) => KnowledgeKind::MergeRequests,
            Self::Specification(_) => KnowledgeKind::Specifications,
            Self::Architecture(_) => KnowledgeKind::Architecture,
            Self::Decision(_) => KnowledgeKind::Decisions,
        }
    }

    pub fn repo_id(&self) -> RepoId {
        match self {
            Self::Commit(hit) => hit.repo_id,
            Self::File(hit) => hit.repo_id,
            Self::Code(hit) => hit.repo_id,
            Self::MergeRequest(hit) => hit.repo_id,
            Self::Specification(hit) => hit.repo_id,
            Self::Architecture(hit) => hit.repo_id,
            Self::Decision(hit) => hit.repo_id,
        }
    }

    pub fn distance(&self) -> f64 {
        match self {
            Self::Commit(hit) => hit.distance,
            Self::File(hit) => hit.distance,
            Self::Code(hit) => hit.distance,
            Self::MergeRequest(hit) => hit.distance,
            Self::Specification(hit) => hit.distance,
            Self::Architecture(hit) => hit.distance,
            Self::Decision(hit) => hit.distance,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct KnowledgeAnswer {
    pub hits: Vec<KnowledgeHit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeError {
    EmptyQuery,
    Embed(String),
    Search { kind: KnowledgeKind, message: String },
}

impl std::fmt::Display for KnowledgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyQuery => write!(f, "query must not be empty"),
            Self::Embed(message) => write!(f, "failed to embed the query: {message}"),
            Self::Search { kind, message } => write!(f, "{kind:?} search failed: {message}"),
        }
    }
}

impl std::error::Error for KnowledgeError {}

#[async_trait]
pub trait KnowledgeStore: Send + Sync {
    async fn query(&self, claims: &Claims, query: &KnowledgeQuery) -> Result<KnowledgeAnswer, KnowledgeError>;
}

/// The store over the platform's own indexes.
pub struct IndexKnowledgeStore {
    embedder: Arc<dyn Embedder>,
    index: Arc<PgVectorIndex>,
    authorizer: Arc<dyn Authorizer>,
}

impl IndexKnowledgeStore {
    pub fn new(embedder: Arc<dyn Embedder>, index: Arc<PgVectorIndex>, authorizer: Arc<dyn Authorizer>) -> Self {
        Self { embedder, index, authorizer }
    }

    async fn readable(&self, claims: &Claims, repo_ids: &[RepoId]) -> Vec<RepoId> {
        let mut readable = Vec::new();
        for repo_id in repo_ids {
            if readable.contains(repo_id) {
                continue;
            }
            if self.authorizer.enforce(claims, Resource::Repository(*repo_id), Action::Read).await.is_ok() {
                readable.push(*repo_id);
            }
        }
        readable
    }
}

/// The text each `semantic_search_*` tool embeds for a query, so that the same words find the same neighbours.
fn embedded_text(kind: KnowledgeKind, text: &str) -> String {
    match kind {
        KnowledgeKind::Commits => text.to_owned(),
        KnowledgeKind::Decisions => format!("query: decision rationale {text}"),
        _ => format!("query: {text}"),
    }
}

fn search_failed<E: std::fmt::Display>(kind: KnowledgeKind) -> impl Fn(E) -> KnowledgeError {
    move |e| KnowledgeError::Search { kind, message: e.to_string() }
}

fn path_in_scope(claims: &Claims, path: &str) -> bool {
    claims.agent_scope.path_globs.as_ref().is_none_or(|globs| globs.iter().any(|glob| path_glob_matches(path, glob)))
}

#[async_trait]
impl KnowledgeStore for IndexKnowledgeStore {
    async fn query(&self, claims: &Claims, query: &KnowledgeQuery) -> Result<KnowledgeAnswer, KnowledgeError> {
        if query.text.trim().is_empty() {
            return Err(KnowledgeError::EmptyQuery);
        }
        let readable = self.readable(claims, &query.repo_ids).await;
        if readable.is_empty() {
            return Ok(KnowledgeAnswer::default());
        }
        let mut kinds: Vec<KnowledgeKind> = Vec::new();
        for kind in &query.kinds {
            if !kinds.contains(kind) {
                kinds.push(*kind);
            }
        }
        // One embedding call for the distinct texts: five of the seven kinds share one.
        let mut texts: Vec<String> = Vec::new();
        for kind in &kinds {
            let text = embedded_text(*kind, &query.text);
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
        let vectors = self.embedder.embed(&texts).await.map_err(|e| KnowledgeError::Embed(e.to_string()))?;
        if vectors.len() != texts.len() {
            return Err(KnowledgeError::Embed("the embedder returned a different number of vectors than texts".to_owned()));
        }
        let model = self.embedder.model_id();
        let limit = query.limit.max(1);
        let mut hits = Vec::new();
        for kind in kinds {
            let text = embedded_text(kind, &query.text);
            let vector = &vectors[texts.iter().position(|known| *known == text).unwrap_or_default()];
            match kind {
                KnowledgeKind::Commits => hits.extend(self.index.search_commits_in(&readable, model, vector, limit).await.map_err(search_failed(kind))?.into_iter().map(KnowledgeHit::Commit)),
                KnowledgeKind::Files => hits.extend(
                    self.index.search_files_in(&readable, model, vector, limit).await.map_err(search_failed(kind))?.into_iter().filter(|hit| path_in_scope(claims, &hit.path)).map(KnowledgeHit::File),
                ),
                KnowledgeKind::Code => hits.extend(
                    self.index
                        .search_code_chunks_in(&readable, model, vector, limit, SEMANTIC_SEARCH_CODE_PER_FILE, query.include_tests)
                        .await
                        .map_err(search_failed(kind))?
                        .into_iter()
                        .filter(|hit| path_in_scope(claims, &hit.path))
                        .map(KnowledgeHit::Code),
                ),
                KnowledgeKind::MergeRequests => hits.extend(self.index.search_merge_requests_in(&readable, model, vector, limit).await.map_err(search_failed(kind))?.into_iter().map(KnowledgeHit::MergeRequest)),
                KnowledgeKind::Specifications => hits.extend(self.index.search_spec_requirements_in(&readable, model, vector, limit).await.map_err(search_failed(kind))?.into_iter().map(KnowledgeHit::Specification)),
                KnowledgeKind::Architecture => hits.extend(self.index.search_architecture_elements_in(&readable, model, vector, limit).await.map_err(search_failed(kind))?.into_iter().map(KnowledgeHit::Architecture)),
                KnowledgeKind::Decisions => hits.extend(self.index.search_decision_records_in(&readable, model, vector, limit).await.map_err(search_failed(kind))?.into_iter().map(KnowledgeHit::Decision)),
            }
        }
        Ok(KnowledgeAnswer { hits })
    }
}
