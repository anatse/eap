//! Parameters and answers of the code tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetRepoTreeParams {
    pub repo_id: Uuid,
    /// A tree-relative path with no leading slash (`""` for the repo
    /// root) — matches `apps/server::browse`'s own convention.
    #[serde(default)]
    pub path: String,
    /// A branch/tag short name or a raw commit sha. Empty means this
    /// repository's own default branch.
    #[serde(default)]
    pub r#ref: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TreeEntrySummary {
    pub name: String,
    pub oid: String,
    pub is_dir: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetRepoTreeOutput {
    pub entries: Vec<TreeEntrySummary>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetFileContentParams {
    pub repo_id: Uuid,
    pub path: String,
    /// A branch/tag or immutable commit SHA. Empty means the default branch.
    #[serde(default)]
    pub r#ref: String,
    /// 1-based inclusive range. Omit both for the first page.
    #[serde(default)]
    pub start_line: Option<usize>,
    /// 1-based inclusive range end.
    #[serde(default)]
    pub end_line: Option<usize>,
    /// Decimal next-line cursor returned by the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetFileContentOutput {
    pub path: String,
    pub source_sha: String,
    pub size: usize,
    pub is_binary: bool,
    pub start_line: usize,
    pub end_line: usize,
    pub total_lines: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Present only for valid-UTF-8, non-binary content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetBlameParams {
    pub repo_id: Uuid,
    pub path: String,
    /// A branch/tag short name or a raw commit sha. Empty means this
    /// repository's own default branch.
    #[serde(default)]
    pub r#ref: String,
}

/// One attributed line — field-for-field `history::BlameLineResponse`'s
/// own REST shape (`GET /repos/{id}/blame`), so a caller reading both
/// surfaces never has to reconcile two different vocabularies for the
/// same fact.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct BlameLineSummary {
    pub oid: String,
    pub author_name: String,
    pub author_email: String,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub summary: String,
    pub line_number: usize,
    pub content: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetBlameOutput {
    pub lines: Vec<BlameLineSummary>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchCommitsParams {
    pub q: String,
    /// Narrows to one repository. Omitted searches across every
    /// repository the caller can read.
    #[serde(default)]
    pub repo_id: Option<Uuid>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CommitHitSummary {
    pub repo_id: Uuid,
    pub sha: String,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub score: f32,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SearchCommitsOutput {
    pub hits: Vec<CommitHitSummary>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchCodeParams {
    pub repo_id: Uuid,
    /// What to look for, in words: identifiers (`publish_explore_result`) or plain words (`explorer answer
    /// publish`). Words of three letters or more count; a word matches however the code spells it
    /// (`snake_case`, `CamelCase`, `kebab-case`). Not a regular expression.
    pub query: String,
    /// How many files to return (default 5, at most 20).
    #[serde(default)]
    pub limit: Option<i64>,
    /// Only search under this directory or file, e.g. `crates/agentgw`.
    #[serde(default)]
    pub path_prefix: Option<String>,
    /// Branch, tag or commit to search; the default branch when omitted.
    #[serde(default)]
    pub r#ref: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SearchCodeLine {
    /// 1-based, for a ranged read (`start_line`/`end_line`).
    pub line: usize,
    pub text: String,
    /// How many distinct words of the query this line holds.
    pub words: usize,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SearchCodeHit {
    pub path: String,
    pub score: f64,
    /// The best lines of the file, best first.
    pub lines: Vec<SearchCodeLine>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SearchCodeOutput {
    /// The resolved commit that was searched.
    pub source_sha: String,
    /// The words of the query that were searched for.
    pub words: Vec<String>,
    /// Files that held at least one word, before the cut to `limit`.
    pub files_matched: usize,
    /// The search stopped at its byte limit before it read the whole tree.
    pub truncated: bool,
    pub hits: Vec<SearchCodeHit>,
}

    pub words: Vec<String>,
    /// Files that held at least one word, before the cut to `limit`.
    pub files_matched: usize,
    /// The search stopped at its byte limit before it read the whole tree.
    pub truncated: bool,
    pub hits: Vec<SearchCodeHit>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IndexRepositoryParams {
    pub repo_id: Uuid,
    /// Branch/tag short name or a raw commit sha to index. Empty means
    /// the repository's own default branch.
    #[serde(default)]
    pub r#ref: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct IndexRepositoryOutput {
    pub commit: String,
    pub occurrences_indexed: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindCodeReferencesParams {
    pub repo_id: Uuid,
    /// A real SCIP symbol string (exact match) or a plain name (matched
    /// case-insensitively against a defining occurrence's display name)
    /// — e.g. `"GitBackend"` or `"create_repo"`.
    pub query: String,
    /// `true` narrows to definition sites only; `false` (the default)
    /// returns every occurrence, which is the practical shape of "find
    /// references" (or, for a function symbol, "find call sites" — true
    /// caller-*function* resolution is real, deferred scope, see this
    /// crate's own module doc).
    #[serde(default)]
    pub only_definitions: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CodeOccurrenceSummary {
    pub symbol: String,
    pub display_name: Option<String>,
    pub relative_path: String,
    pub is_definition: bool,
    pub start_line: i32,
    pub start_char: i32,
    pub end_line: i32,
    pub end_char: i32,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct FindCodeReferencesOutput {
    pub occurrences: Vec<CodeOccurrenceSummary>,
}
