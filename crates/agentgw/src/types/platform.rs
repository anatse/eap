//! Parameters and answers of the platform tools.

use crate::*;

/// Build metadata for the backend process serving the request.
///
/// The version can be overridden by the deployment with `APP_BUILD_VERSION`.
/// Git SHA and timestamp are embedded by the image build. Runtime values
/// cannot identify the executable artifact because they can be changed
/// independently when a container starts.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct BackendBuildInfo {
    pub service: String,
    pub version: String,
    pub git_sha: String,
    pub built_at: String,
    pub schema_head: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct ListRepositoriesParams {}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct GetBackendBuildInfoParams {}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RepositorySummary {
    pub id: Uuid,
    pub path: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListRepositoriesOutput {
    pub repositories: Vec<RepositorySummary>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetToolSkillsParams {
    pub repo_id: Uuid,
    /// The tools to describe, in the order the card list should come back.
    /// Names the platform does not have are skipped.
    pub tools: Vec<String>,
    /// Parameters the caller fills in itself (for example `repo_id`); they are
    /// left out of every card.
    #[serde(default)]
    pub omit_params: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ToolSkillCard {
    pub tool: String,
    pub summary: String,
    /// When to call the tool; absent when the platform has written none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_when: Option<String>,
    /// When not to call it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_for: Option<String>,
    pub required: Vec<String>,
    pub optional: Vec<String>,
    pub example_arguments: serde_json::Value,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetToolSkillsOutput {
    pub skills: Vec<ToolSkillCard>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListCapabilitiesParams {
    pub repo_id: Uuid,
    #[serde(rename = "ref", default)]
    pub line_ref: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CapabilitySummary {
    pub key: String,
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub requirement_count: usize,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListCapabilitiesOutput {
    /// System that owns the projected specification, when the repository is registered into one.
    pub system_id: Option<Uuid>,
    /// The repository whose `openspec/specs/` these capabilities were read
    /// from. For an implementation repository inside a System this is the
    /// System's `SPEC` repository, not `repo_id` (REQ-AGENT-SDD-021).
    pub source_repo_id: Uuid,
    /// `"own"`, `"system"`, or `"own_system_has_no_spec"` -- see
    /// `spec::SpecResolution`. `"own_system_has_no_spec"` means the
    /// repository's own tree is a temporary fallback, not the System's
    /// specification.
    pub resolution: String,
    /// The requested repository still has its own `openspec/specs/`
    /// projection, but these capabilities came from the System's SPEC
    /// repository. The local tree is not the System's specification.
    pub requested_repo_has_own_projection: bool,
    pub source_sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
    /// User-reported (2026-09-10): a repository re-registered to a
    /// different System since its last push keeps reading its *old*
    /// System's capabilities/change history, with no error and no
    /// indication anything is stale -- see
    /// `spec::StoredSpecs::system_registration_out_of_date`'s own doc.
    /// `true` means a fresh push would very likely change what this tool
    /// reports (`get_spec_change`/`list_spec_changes` for the System this
    /// repository actually belongs to now, not the one baked into this
    /// response).
    pub system_registration_out_of_date: bool,
    pub capabilities: Vec<CapabilitySummary>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConsolidationPreviewParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub line_ref: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ConsolidationCapabilityOutput {
    pub key: String,
    pub title: Option<String>,
    pub requirement_count: usize,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ConsolidationRequirementOutput {
    pub capability_key: String,
    pub requirement_key: String,
    pub name: String,
    /// `false` for a provisional `PROV-…` key.
    pub stable: bool,
    /// The id is already allocated in this System.
    pub id_issued: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ConsolidationCollisionOutput {
    pub capability_key: String,
    pub requirement_key: Option<String>,
    /// `capability_metadata_differs` or `requirement_text_differs`.
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ConsolidationPreviewOutput {
    pub system_id: Uuid,
    /// `None` when the System has no SPEC repository yet.
    pub spec_repo_id: Option<Uuid>,
    pub local_source_sha: String,
    pub system_source_sha: Option<String>,
    pub line_ref: Option<String>,
    pub local_source_ref: Option<String>,
    pub system_source_ref: Option<String>,
    pub new_capabilities: Vec<ConsolidationCapabilityOutput>,
    pub new_requirements: Vec<ConsolidationRequirementOutput>,
    pub identical_requirements: usize,
    pub collisions: Vec<ConsolidationCollisionOutput>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetRequirementParams {
    pub repo_id: Uuid,
    pub requirement_key: String,
    #[serde(rename = "ref", default)]
    pub line_ref: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ScenarioOutput {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct RequirementOutput {
    pub id: String,
    pub is_stable: bool,
    pub name: String,
    pub text: String,
    pub scenarios: Vec<ScenarioOutput>,
    pub capability_key: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetRequirementOutput {
    pub requirement: RequirementOutput,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_repo_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_ref: Option<String>,
}

/// `add-working-agreement-tool`, task 1.2. `artifact_type` is one of the
/// keys `openspec/config.yaml`'s own `rules:` map uses (`"proposal"`,
/// `"specs"`, `"tasks"`, ...) -- whatever the repository declared, not a
/// closed enum the platform hardcodes.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetWorkingAgreementParams {
    pub repo_id: Uuid,
    #[serde(default)]
    pub r#ref: String,
    #[serde(default)]
    pub artifact_type: Option<String>,
}

/// Where one resolved slot came from (REQ-AGENT-SDD-033/034): which of the
/// three levels, which of the two channels, and -- for an organization
/// level -- which ancestor's `ltree` path.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WorkingAgreementProvenance {
    /// `"repository"`, `"organization"`, or `"deployment"`.
    pub level: String,
    /// `"file"` (`openspec/config.yaml`) or `"platform"` (a platform-side
    /// setting).
    pub channel: String,
    /// The declaring organization's `ltree` path -- present only when
    /// `level` is `"organization"`.
    pub org_path: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WorkingAgreementRuleOutput {
    pub artifact_type: String,
    pub text: String,
    pub source: WorkingAgreementProvenance,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WorkingAgreementArtifactTypeOutput {
    pub artifact_type: String,
    pub source: WorkingAgreementProvenance,
}

/// REQ-AGENT-SDD-028/030/031/033/034: one context/type-scoped read of the
/// working agreement effective for `repo_id`, resolved across
/// `openspec/config.yaml` and the platform-side declarations at
/// repository / organization / deployment level -- never a platform-held
/// copy, never another repository's content.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetWorkingAgreementOutput {
    pub repo_id: Uuid,
    /// `None` when no context is declared for this repository at any level.
    pub context: Option<String>,
    pub context_source: Option<WorkingAgreementProvenance>,
    /// Set only when `artifact_type` was given and a rule for it is
    /// declared at some level.
    pub rule: Option<WorkingAgreementRuleOutput>,
    /// Set only when `artifact_type` was *not* given: every type with a
    /// declared rule, each pointing at where its rule resolves from --
    /// REQ-AGENT-SDD-030's "перечень типов".
    pub available_artifact_types: Vec<WorkingAgreementArtifactTypeOutput>,
    /// `false` means nothing at all is declared for this repository at any
    /// level (REQ-AGENT-SDD-031) -- distinct from `true` with `rule: None`,
    /// which means something is declared, just not for the requested type.
    pub has_agreement: bool,
    /// Set only when `has_agreement` is `false`: why, so the caller can
    /// tell "nothing declared" from a transport error rather than guess.
    pub incomplete_reason: Option<String>,
}
