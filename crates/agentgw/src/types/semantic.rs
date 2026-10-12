//! Parameters and answers of the semantic tools.

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchCommitsParams {
    pub repo_id: Uuid,
    /// A natural-language description of what a commit did -- embedded
    /// with the same model every indexed commit message was, then
    /// matched by real cosine-distance nearest-neighbor search, not
    /// keyword matching (e.g. "fix a login bug" can match a commit that
    /// never says "login" or "bug" verbatim -- see `search_commits`,
    /// above, for the keyword-matching counterpart over the same corpus).
    pub query: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticCommitHit {
    pub sha: String,
    /// pgvector's own real cosine distance -- 0.0 is identical, larger
    /// is less similar. Not inverted into a "score" here, the same "the
    /// real number the store returns, not a derived one" choice
    /// `intelligence::SemanticHit` itself already makes.
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchCommitsOutput {
    pub hits: Vec<SemanticCommitHit>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchCodeParams {
    pub repo_id: Uuid,
    /// What the code does, described in English: "where the explorer's answer is published into the
    /// conversation". Matched by meaning against windows of about 40 lines of source code, not against
    /// keywords. English works best: a description in another language tends to land on text in that language
    /// (comments, fixtures) rather than on the code, so translate the question first.
    pub query: String,
    /// How many windows to return (default 8, at most 20).
    #[serde(default)]
    pub limit: Option<i64>,
    /// Also return windows of test code (default false: tests name the same things the code does).
    #[serde(default)]
    pub include_tests: Option<bool>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticCodeHitOutput {
    pub path: String,
    /// 1-based, inclusive: the lines of the window, to read with get_file_content.
    pub start_line: i32,
    pub end_line: i32,
    /// The first line of the window.
    pub preview: String,
    pub is_test: bool,
    /// The blob this window was cut from, so the exact indexed version can be read.
    pub blob_oid: String,
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchCodeOutput {
    pub hits: Vec<SemanticCodeHitOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchFilesParams {
    pub repo_id: Uuid,
    /// A natural-language description of the file or behavior the agent is
    /// looking for. This is embedded as an E5 query and compared with the
    /// indexed file passages, not matched by literal keywords.
    pub query: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticFileHitOutput {
    pub path: String,
    pub blob_oid: String,
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchFilesOutput {
    pub hits: Vec<SemanticFileHitOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchMergeRequestsParams {
    pub repo_id: Uuid,
    /// Natural-language description of the change or review context.
    pub query: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticMergeRequestHitOutput {
    pub mr_id: Uuid,
    pub title: String,
    pub description: String,
    pub source_sha: Option<String>,
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchMergeRequestsOutput {
    pub hits: Vec<SemanticMergeRequestHitOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchSpecificationsParams {
    pub repo_id: Uuid,
    /// Natural-language description of the behavior or requirement.
    pub query: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSpecificationHitOutput {
    pub requirement_id: Uuid,
    pub capability_key: String,
    pub requirement_key: String,
    pub name: String,
    pub text: String,
    pub source_sha: String,
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchSpecificationsOutput {
    pub hits: Vec<SemanticSpecificationHitOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchArchitectureParams {
    pub repo_id: Uuid,
    /// Natural-language description of an architecture element or boundary.
    pub query: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticArchitectureElementHitOutput {
    pub element_id: Uuid,
    pub stable_id: Option<String>,
    pub name: String,
    pub kind: String,
    pub source_sha: String,
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchArchitectureOutput {
    pub hits: Vec<SemanticArchitectureElementHitOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SemanticSearchDecisionsParams {
    pub repo_id: Uuid,
    /// Natural-language description of the rationale or trade-off.
    pub query: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticDecisionRecordHitOutput {
    pub decision_id: Uuid,
    pub title: String,
    pub body: String,
    pub commit_sha: Option<String>,
    pub mr_id: Option<Uuid>,
    pub author_kind: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub distance: f64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SemanticSearchDecisionsOutput {
    pub hits: Vec<SemanticDecisionRecordHitOutput>,
}
