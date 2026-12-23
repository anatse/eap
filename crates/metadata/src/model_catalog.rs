//! Providers, model deployments and runtimes as versioned platform entities
//! (`model-provider-admin`, REQ-MPA-001).
//!
//! An entity is a stable identity (`org + kind + slug`); each change to it,
//! enabling and disabling included, is a new immutable version. A run pins the
//! version it started on, and history is never rewritten by an edit.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Result};
use serde::Deserialize;
use serde_json::Value;
use sha2::Digest;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogKind {
    Provider,
    Deployment,
    Runtime,
    Profile,
    Assignment,
    /// A named set of notes and tools for a model (`skill-sets`).
    Skillset,
    /// A named, versioned sequence of coding-attempt stages
    /// (`agent-coding-iteration`, REQ-ACI-018): the stage list itself, kept
    /// out of controller code the same way `Skillset` kept per-model prompts
    /// out of it. A profile refers to one by slug (`process_ref`); the
    /// numeric attempt/escalation/advisor limits stay on the profile
    /// (REQ-ACI-004, decided 2026-09-28) and are not part of this entity.
    Process,
    /// An agent image pinned by digest (`agent-images-and-run-journal`, REQ-ARI-001): what the organization built, pushed to a
    /// registry and registered. The platform stores a reference to it, never the image.
    Image,
    /// An OCI registry an organization pushes images to (`agent-images-and-run-journal` D3a, REQ-ARI-006): address, credentials by
    /// secret ref, discovery filters, enabled flag. There is no registry address anywhere else -- not in code, not in platform
    /// configuration; the organization's registries are also the list of hosts an image may come from.
    Registry,
    /// Organization-owned Streamable HTTP MCP endpoint with explicit operator permissions.
    McpConnection,
}

impl CatalogKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Deployment => "deployment",
            Self::Runtime => "runtime",
            Self::Profile => "profile",
            Self::Assignment => "assignment",
            Self::Skillset => "skillset",
            Self::Process => "process",
            Self::Image => "image",
            Self::Registry => "registry",
            Self::McpConnection => "mcp_connection",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "provider" => Ok(Self::Provider),
            "deployment" => Ok(Self::Deployment),
            "runtime" => Ok(Self::Runtime),
            "profile" => Ok(Self::Profile),
            "assignment" => Ok(Self::Assignment),
            "skillset" => Ok(Self::Skillset),
            "process" => Ok(Self::Process),
            "image" => Ok(Self::Image),
            "registry" => Ok(Self::Registry),
            "mcp_connection" => Ok(Self::McpConnection),
            other => Err(Error::InvalidInput(format!("unknown catalog kind {other}"))),
        }
    }
}

/// One version of one entity.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogEntity {
    pub id: Uuid,
    pub org_id: Uuid,
    pub kind: CatalogKind,
    pub slug: String,
    pub version: i32,
    pub body: Value,
    pub created_by: String,
    pub changed_by: String,
    pub changed_at: DateTime<Utc>,
}

#[async_trait]
pub trait ModelCatalogRepository: Send + Sync {
    /// Creates version 1. A second entity with the same `(org, kind, slug)` is a conflict.
    async fn create(
        &self,
        org_id: Uuid,
        kind: CatalogKind,
        slug: &str,
        body: &Value,
        actor: &str,
    ) -> Result<CatalogEntity>;
    /// Appends a version. `expected_version` must be the current one: two
    /// administrators editing the same entity do not silently overwrite each other.
    async fn new_version(
        &self,
        id: Uuid,
        expected_version: i32,
        body: &Value,
        actor: &str,
    ) -> Result<CatalogEntity>;
    /// The current version.
    async fn get(&self, id: Uuid) -> Result<CatalogEntity>;
    async fn get_version(&self, id: Uuid, version: i32) -> Result<CatalogEntity>;
    /// Every version, newest first.
    async fn history(&self, id: Uuid) -> Result<Vec<CatalogEntity>>;
    /// The current version of each entity, optionally narrowed.
    ///
    /// Deleted entities are not listed (model-catalog-cleanup, REQ-MCC-002): every reader of the catalog -- the controller's export,
    /// the credential resolution, the run checks -- sees a deleted entity as absent. [`Self::get`] and the history still return it.
    async fn list(
        &self,
        org_id: Option<Uuid>,
        kind: Option<CatalogKind>,
    ) -> Result<Vec<CatalogEntity>>;
    /// [`Self::list`] with the deleted entities too (for the page that shows them on request).
    async fn list_with_deleted(
        &self,
        org_id: Option<Uuid>,
        kind: Option<CatalogKind>,
    ) -> Result<Vec<CatalogEntity>>;
    /// Soft delete (REQ-MCC-002/003): a new version of the entity with `deleted: true`, the history stays. `Conflict` while another
    /// current, not deleted entity refers to it, or a run on it is under way; the message names what refers to it (kind and slug).
    async fn delete(&self, id: Uuid, expected_version: i32, actor: &str) -> Result<CatalogEntity>;
    /// The catalog-wide revision (the controller's ETag).
    async fn revision(&self) -> Result<i64>;
    /// The organization's dictionary of stack tags (language, stack, framework), sorted (REQ-ARI-004). An image may carry only these as
    /// `stack_tags`.
    async fn stack_tags(&self, org_id: Uuid) -> Result<Vec<String>>;
    /// Replaces the dictionary. A tag already on an image stays there: the dictionary gates writes, it does not rewrite history.
    async fn set_stack_tags(&self, org_id: Uuid, tags: &[String]) -> Result<Vec<String>>;
}

/// Shape-only: the fields are read by serde into a validated type, not by callers.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRefBody {
    store: String,
    name: String,
    #[serde(default)]
    version: Option<u32>,
}

/// Shape-only: the fields are read by serde into a validated type, not by callers.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderBody {
    display_name: String,
    kind: String,
    base_url: String,
    #[serde(default)]
    ca_pem: Option<String>,
    secret_ref: SecretRefBody,
    external: bool,
    enabled: bool,
    #[serde(default)]
    data_residency: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpConnectionBody {
    display_name: String,
    endpoint: String,
    #[serde(default)]
    secret_ref: Option<SecretRefBody>,
    allowed_tools: Vec<McpAllowedToolBody>,
    #[serde(default)]
    discovered_tools: Vec<Value>,
    #[serde(default)]
    health: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpAllowedToolBody {
    name: String,
    effect: String,
}

/// Shape-only: the fields are read by serde into a validated type, not by callers.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeploymentBody {
    provider: String,
    model_id: String,
    compatibility_profile: String,
    #[serde(default)]
    skills: Option<Value>,
    #[serde(default)]
    history: Option<Value>,
    #[serde(default)]
    masking: Option<Value>,
    #[serde(default)]
    input_budget: Option<Value>,
    #[serde(default)]
    command_output: Option<Value>,
    #[serde(default)]
    capabilities: Vec<String>,
    max_concurrency: u32,
    enabled: bool,
    #[serde(default)]
    verification: Option<Value>,
    #[serde(default)]
    token_limit: Option<i64>,
    #[serde(default)]
    token_window_seconds: Option<i64>,
    #[serde(default)]
    max_output_tokens: Option<i64>,
    /// How long the worker waits for the provider to send anything before it gives the request up. Absent means
    /// the worker's default of 180 s; models that think for minutes before the first token need more.
    #[serde(default)]
    request_timeout_seconds: Option<i64>,
    /// REQ-PLW-017: after `failure_threshold` transient provider failures in a row the deployment pauses for `cooldown_seconds`.
    /// Absent or null: no breaker. The settings belong to the deployment entity and are read from its current version.
    #[serde(default)]
    provider_circuit_breaker: Option<CircuitBreakerBody>,
    #[serde(default)]
    gateway_mode: Option<String>,
    /// context-ab-eval REQ-CAB-001: the arm of the context comparison a run on this deployment takes: `compiled` (the default when
    /// absent) or `legacy` (the platform refuses `compile_context_pack`, so the worker renders the pack of the run).
    #[serde(default)]
    context_mode: Option<String>,
    /// REQ-MGW-006: the name under which the Model Gateway sends the response limit: `max_tokens` (the default when absent),
    /// `max_completion_tokens`, or `none` (the limit is reserved but not sent).
    #[serde(default)]
    output_cap_parameter: Option<String>,
    /// Prompt cache behavior confirmed for this deployment's exact provider/proxy/adapter path.
    #[serde(default)]
    prompt_cache: Option<PromptCacheBody>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptCacheBody {
    mode: String,
    #[serde(default)]
    retention: Option<String>,
}

const PROMPT_CACHE_MODES: [&str; 4] = ["automatic", "explicit", "unsupported", "unknown"];

const OUTPUT_CAP_PARAMETER_MESSAGE: &str =
    "output_cap_parameter must be one of max_tokens, max_completion_tokens or none";
const CONTEXT_MODE_MESSAGE: &str = "context_mode must be either compiled or legacy";

/// The settings of a deployment's circuit breaker: both numbers or no breaker at all.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CircuitBreakerBody {
    failure_threshold: i64,
    cooldown_seconds: i64,
}

/// Bounds of a breaker's `failure_threshold`: one failure is already a pattern for some providers, above a hundred the breaker never acts.
pub const CIRCUIT_BREAKER_THRESHOLD_RANGE: std::ops::RangeInclusive<i64> = 1..=100;
/// Bounds of a breaker's `cooldown_seconds`: up to an hour, the longest a provider outage is waited out without a person.
pub const CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE: std::ops::RangeInclusive<i64> = 1..=3600;

/// The bounds of a deployment's `request_timeout_seconds`: below ten seconds no provider answers, above an hour a dead
/// connection holds the worker's attempt longer than its own deadline.
pub const MODEL_REQUEST_TIMEOUT_SECONDS_RANGE: std::ops::RangeInclusive<i64> = 10..=3600;

/// A named set of notes and tools for a model (`skill-sets`, REQ-SKS-001). The
/// tools are checked against the platform's registry by the server, which owns
/// the registry; the shape and the length are checked here.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillsetBody {
    display_name: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    tools: Option<Vec<String>>,
}

/// A named, versioned stage sequence for the `coding` role's attempt cycle
/// (`agent-coding-iteration`, REQ-ACI-018). Whether a named skill/tool or a
/// `platform` stage name actually exists is checked against the platform's
/// registries by the server (REQ-ACI-019), the same division `SkillsetBody`
/// above already draws for `tools`; the shape and structural rules are
/// checked here.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessDefinitionBody {
    #[serde(default)]
    display_name: String,
    stages: Vec<ProcessStageBody>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessStageBody {
    name: String,
    kind: String,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    tools: Vec<String>,
    /// REQ-ACI-003: failure class -> the skill variant (one of `skills`) the next attempt gets.
    #[serde(default)]
    variants: std::collections::BTreeMap<String, String>,
}

/// Who may use a worker profile: an organization or one repository, allow or deny.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignmentBody {
    profile_id: String,
    profile_version: u32,
    scope: AssignmentScope,
    effect: String,
    enabled: bool,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignmentScope {
    kind: String,
    id: String,
}

/// Where and how images of a registry are searched (D3b). Everything is optional: an empty filter list is "all", an absent tag pattern
/// is "every tag".
#[allow(dead_code)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryDiscovery {
    #[serde(default)]
    repositories: Vec<String>,
    #[serde(default)]
    tag_pattern: Option<String>,
    #[serde(default = "default_true")]
    use_catalog_api: bool,
}

fn default_true() -> bool {
    true
}

/// An OCI registry: its address, the secret holding the pull credentials, the search filters and whether new images may be
/// registered from it (D3a).
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryBody {
    display_name: String,
    url: String,
    #[serde(default)]
    secret_ref: Option<SecretRefBody>,
    #[serde(default)]
    discovery: RegistryDiscovery,
    enabled: bool,
    /// REQ-ARI-009: how to get a token from the registry's token service -- `basic` (the credentials of the registry go to `login_url` as
    /// Basic) or `anonymous` (no credentials, for public images). Set together with `login_url`.
    #[serde(default)]
    login_type: Option<String>,
    /// The address that gives the token (`https://harbor.corp/service/token?service=...`): written by the administrator, never taken from an
    /// answer of the registry. No user name or password in it.
    #[serde(default)]
    login_url: Option<String>,
    /// The field of the JSON answer that holds the token; `token` when absent.
    #[serde(default)]
    token_field: Option<String>,
}

/// The token settings of a registry (`registry-bearer-auth` BA-D1): all or none of `login_type` and `login_url`, a known type, an address that
/// is http(s) with no credentials in it and no less protected than the registry, a secret where the type uses one, a plain field name.
fn check_registry_login(body: &RegistryBody) -> Result<()> {
    let (login_type, login_url, token_field) = (
        body.login_type.as_deref(),
        body.login_url.as_deref(),
        body.token_field.as_deref(),
    );
    if login_type.is_none() && login_url.is_none() && token_field.is_none() {
        return Ok(());
    }
    let Some(login_type) = login_type else {
        return Err(invalid(
            "login_type is required when login_url or token_field is set (basic, oauth2 or anonymous)",
        ));
    };
    match login_type.to_ascii_lowercase().as_str() {
        "basic" | "oauth2" if body.secret_ref.is_none() => {
            return Err(invalid(
                "login_type basic and oauth2 send the credentials of the registry to login_url: set a secret on the registry",
            ));
        }
        "basic" | "oauth2" | "anonymous" => {}
        other => {
            return Err(invalid(format!(
                "login_type must be basic, oauth2 or anonymous, got {other:?}"
            )));
        }
    }
    let Some(login_url) = login_url else {
        return Err(invalid(
            "login_url is required with login_type: the address that gives the token",
        ));
    };
    let (scheme, rest) = login_url
        .split_once("://")
        .ok_or_else(|| invalid("login_url must be an http(s) URL"))?;
    if !matches!(scheme, "http" | "https") || login_url.contains(char::is_whitespace) {
        return Err(invalid("login_url must be an http(s) URL"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(invalid(
            "login_url must not carry a user name or password: the credentials are the secret of the registry",
        ));
    }
    if authority.is_empty() || authority.starts_with(':') || rest.contains('#') {
        return Err(invalid("login_url needs a host and no fragment"));
    }
    if scheme == "http" && body.url.starts_with("https://") {
        return Err(invalid(
            "login_url is http but the registry is https: the token service must not be less protected than the registry",
        ));
    }
    if let Some(field) = token_field
        && (field.is_empty()
            || !field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')))
    {
        return Err(invalid(
            "token_field is the name of a field of the answer: letters, digits, '_', '-', '.'",
        ));
    }
    Ok(())
}

/// An agent image: a registry reference pinned by digest, the tags the picker filters by and the roles it may serve
/// (`agent-images-and-run-journal` D1). `registry` names the `Registry` entity it lives in by slug; `verified_at`/`verified_digest`
/// are written by the server after it asked that registry, not typed by a person.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageBody {
    display_name: String,
    #[serde(default)]
    description: String,
    registry: String,
    reference: String,
    #[serde(default)]
    source_tag: Option<String>,
    #[serde(default)]
    stack_tags: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    roles: Vec<String>,
    #[serde(default)]
    verified_at: Option<String>,
    #[serde(default)]
    verified_digest: Option<String>,
}

/// A worker profile: what runs (image), with what limits and isolation. Its id
/// and version are the entity's slug and version.
fn default_profile_max_attempts() -> u32 {
    3
}
fn default_profile_escalation_depth() -> u32 {
    1
}
fn default_profile_advisor_consultations_per_attempt() -> u32 {
    1
}
fn default_profile_provider_retry_delay_seconds() -> u32 {
    300
}
fn default_profile_max_model_limit_wait_seconds() -> u32 {
    172_800
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileBody {
    /// Stable organization-scoped agent identity asserted only by the trusted controller.
    #[serde(default)]
    agent_identity_id: Option<Uuid>,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    purpose: String,
    /// Instructions for managed reviewer/supervisor runs; kept apart from task text.
    #[serde(default)]
    instructions: Option<String>,
    /// Skillset catalog versions pinned by this profile version.
    #[serde(default)]
    review_skillsets: Vec<ReviewSkillsetReference>,
    #[serde(default)]
    review_preset: Option<String>,
    ready: bool,
    capabilities: Vec<String>,
    #[serde(default)]
    allowed_tools: Vec<String>,
    /// Versioned external MCP connections and tools pinned to each Agent Run.
    #[serde(default)]
    external_mcp: Vec<ProfileMcpBindingBody>,
    isolation: String,
    /// The image a profile written before the catalog had images carries as a string. Still accepted and run; a profile that names an
    /// `image` does not need it, and when both are there the image wins (REQ-ARI-003).
    #[serde(default)]
    image_digest: String,
    /// REQ-ARI-003: the slug of the `Image` this profile runs. The feed gives the controller that image's reference, so editing the
    /// image reaches the next Job; the reference also stops the image being deleted from under the profile.
    #[serde(default)]
    image: Option<String>,
    service_account: String,
    cpu_limit: String,
    memory_limit: String,
    deadline_seconds: u64,
    #[serde(default = "default_profile_max_attempts")]
    max_attempts: u32,
    #[serde(default)]
    max_provider_attempts: Option<u32>,
    #[serde(default = "default_profile_escalation_depth")]
    escalation_depth: u32,
    #[serde(default = "default_profile_advisor_consultations_per_attempt")]
    advisor_consultations_per_attempt: u32,
    /// managed-agent-operability 6.11 (REQ-MAR-014): the round/tool budget is an explicit choice. Absent is
    /// `None` (no serde default), and `validate_body` refuses it naming the field; the legacy worker default
    /// is never silently applied to a newly saved profile again.
    #[serde(default)]
    max_model_rounds: Option<u32>,
    #[serde(default)]
    max_tool_calls: Option<u32>,
    /// REQ-ACI-018: the stage sequence this profile's cycle uses, by slug of
    /// a `Process` entity. Absent means the controller's built-in default
    /// sequence. Deliberately separate from `max_attempts`/`escalation_depth`/
    /// `advisor_consultations_per_attempt` above, which stay the profile's
    /// own fields (2026-09-28) and are not part of the referenced process.
    #[serde(default)]
    process_ref: Option<String>,
    /// REQ-ACI-016: the slug of the `Deployment` that advises this profile's attempts -- a stronger model
    /// than the one the profile runs. Absent or empty: the profile has no advisor, whatever
    /// `advisor_consultations_per_attempt` says.
    #[serde(default)]
    advisor_deployment: Option<String>,
    /// REQ-ACI-011: seconds a retry waits after the model provider could not answer and named no `Retry-After`.
    #[serde(default = "default_profile_provider_retry_delay_seconds")]
    provider_retry_delay_seconds: u32,
    /// REQ-ACI-025: the whole time a chain may wait on model limits, in seconds (0 to 604800). Zero: no wait, the
    /// provider's failure spends a try. Absent: 48 hours.
    #[serde(default = "default_profile_max_model_limit_wait_seconds")]
    max_model_limit_wait_seconds: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewSkillsetReference {
    skillset: String,
    version: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileMcpBindingBody {
    alias: String,
    connection: String,
    version: i32,
    tools: Vec<String>,
}

/// Shape-only: the fields are read by serde into a validated type, not by callers.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeBody {
    profile_id: String,
    profile_version: u32,
    role: String,
    deployment: String,
    priority: i32,
    max_concurrency: u32,
    #[serde(default)]
    allowed_networks: Vec<String>,
    enabled: bool,
}

/// The skill set a deployment's skills profile names, if any. A set stands in for
/// the deployment's own notes and tools, so naming both is refused: two sources of
/// the same text would leave it unclear which one the model is given
/// (`skill-sets` REQ-SKS-002).
fn skill_set_reference(skills: Option<&Value>) -> Result<Option<String>> {
    let Some(set) = skills
        .and_then(|skills| skills.get("set"))
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    let Some(set) = set.as_str() else {
        return Err(invalid("skills.set must be the name of a skill set"));
    };
    if !valid_slug(set) {
        return Err(invalid("skills.set must be the slug of a skill set"));
    }
    let own = |field: &str| {
        skills
            .and_then(|skills| skills.get(field))
            .is_some_and(|value| !value.is_null())
    };
    if own("notes") || own("tools") {
        return Err(invalid(
            "skills.set cannot be combined with skills.notes or skills.tools: use a skill set or the deployment's own fields, not both",
        ));
    }
    Ok(Some(set.to_owned()))
}

/// REQ-ACI-018: a profile's optional reference to a `Process` entity, the
/// same shape `skill_set_reference` above already gives `skills.set`.
fn process_reference(process_ref: &Option<String>) -> Result<Option<String>> {
    let Some(process_ref) = process_ref.as_deref().filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if !valid_slug(process_ref) {
        return Err(invalid(
            "process_ref must be the slug of a process definition",
        ));
    }
    Ok(Some(process_ref.to_owned()))
}

fn strings_of(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidInput(message.into())
}

fn non_empty(field: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(invalid(format!("{field} must not be empty")));
    }
    Ok(())
}

fn valid_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// The roles a managed worker can take; an image names those it may serve.
const IMAGE_ROLES: [&str; 5] = ["explore", "propose", "coding", "reviewer", "supervisor"];

/// `[a-z0-9][a-z0-9.+-]*`: a tag on an image or in the stack dictionary.
fn valid_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    bytes.len() <= 63
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-')
        })
}

fn check_tags(field: &str, tags: &[String]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for tag in tags {
        if !valid_tag(tag) {
            return Err(invalid(format!(
                "{field}: {tag:?} is not a tag (lowercase letters, digits, '.', '+' and '-', starting with a letter or digit)"
            )));
        }
        if !seen.insert(tag.as_str()) {
            return Err(invalid(format!("{field}: {tag} is listed twice")));
        }
    }
    Ok(())
}

/// An image reference must pin a digest: `<name>@sha256:<64 lowercase hex>` (REQ-ARI-001). A substring test for `sha256` would let
/// `repo:sha256` or a truncated digest through, and the profile would then run an image nobody verified.
fn check_image_reference(reference: &str) -> Result<()> {
    let Some((name, digest)) = reference.split_once("@sha256:") else {
        return Err(invalid(format!(
            "image reference {reference:?} has no digest: a registered image is pinned as <name>@sha256:<64 hex digits>, a tag alone can move"
        )));
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid(format!(
            "image reference {reference:?}: a sha256 digest is 64 lowercase hex digits"
        )));
    }
    let name_ok = !name.is_empty()
        && name.contains('/')
        && !name.starts_with(['/', ':', '.', '-'])
        && name.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'.' | b'_' | b'-' | b'/' | b':')
        });
    if !name_ok {
        return Err(invalid(format!(
            "image reference {reference:?}: expected <registry host>/<repository>[:tag]@sha256:<digest>"
        )));
    }
    Ok(())
}

/// `host[:port]` of a registry URL, lowercase. Only `http` and `https`, no credentials in the URL, no path: the address is the
/// registry's root, the repositories are named by the images.
pub fn registry_host(url: &str) -> Result<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| invalid("registry url must be an http(s) URL"))?;
    let authority = rest.trim_end_matches('/');
    if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ']) {
        return Err(invalid(
            "registry url must be <scheme>://<host>[:port], without a path, query or credentials",
        ));
    }
    let (host, port) = authority
        .rsplit_once(':')
        .map_or((authority, None), |(host, port)| (host, Some(port)));
    if host.is_empty()
        || port.is_some_and(|port| port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid(
            "registry url has an empty host or a port that is not a number",
        ));
    }
    Ok(authority.to_ascii_lowercase())
}

/// The host part of an image reference (`harbor.corp:5000/agents/rust@sha256:..` -> `harbor.corp:5000`).
pub fn reference_host(reference: &str) -> Option<String> {
    reference
        .split_once('/')
        .map(|(host, _)| host.to_ascii_lowercase())
}

/// REQ-ARI-002 / REQ-ARI-006: an image may be registered from a registry that exists, is enabled, and is the host its reference
/// names. `registry` is the registry entity's body. A registry that is switched off keeps its images but takes no new ones, so
/// `must_be_enabled` is false for an edit that leaves the reference alone.
pub fn check_image_against_registry(
    image: &Value,
    registry_slug: &str,
    registry: &Value,
    must_be_enabled: bool,
) -> Result<()> {
    if must_be_enabled && registry.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Err(invalid(format!(
            "registry {registry_slug} is disabled: no new image can be registered from it"
        )));
    }
    let registry_host = registry_host(
        registry
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let reference = image
        .get("reference")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match reference_host(reference) {
        Some(host) if host == registry_host => Ok(()),
        other => Err(invalid(format!(
            "image host {} is not the host of registry {registry_slug} ({registry_host})",
            other.as_deref().unwrap_or("(none)")
        ))),
    }
}

/// A repository filter: lowercase name characters and `*`.
fn valid_repository_pattern(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern.len() <= 255
        && pattern.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'.' | b'_' | b'-' | b'/' | b'*')
        })
}

/// A shape check that needs no other rows. What the body refers to is checked
/// against the database by the repository.
fn validate_body(kind: CatalogKind, body: &Value) -> Result<Vec<(CatalogKind, String)>> {
    // `deleted` is the catalog's own mark on a version (REQ-MCC-002), not a field of the entity's shape.
    let stripped;
    let body = if body.get("deleted").is_some() {
        let mut copy = body.clone();
        if let Some(object) = copy.as_object_mut() {
            object.remove("deleted");
        }
        stripped = copy;
        &stripped
    } else {
        body
    };
    match kind {
        CatalogKind::Skillset => {
            let body: SkillsetBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid skill set: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            if body
                .notes
                .as_deref()
                .is_some_and(|notes| notes.chars().count() > 1500)
            {
                return Err(invalid("skill set notes are longer than 1500 characters"));
            }
            Ok(Vec::new())
        }
        CatalogKind::Provider => {
            let body: ProviderBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid provider: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            if body.kind != "openai-compatible" {
                return Err(invalid(format!(
                    "provider kind must be openai-compatible, got {}",
                    body.kind
                )));
            }
            if !(body.base_url.starts_with("http://") || body.base_url.starts_with("https://")) {
                return Err(invalid("provider base_url must be an http(s) URL"));
            }
            if body
                .data_residency
                .as_deref()
                .is_some_and(|region| !crate::ai_review_policy::valid_region(region))
            {
                return Err(invalid(
                    "provider data_residency must be a canonical region identifier",
                ));
            }
            non_empty("secret_ref.store", &body.secret_ref.store)?;
            non_empty("secret_ref.name", &body.secret_ref.name)?;
            Ok(Vec::new())
        }
        CatalogKind::Deployment => {
            if body
                .get("gateway_mode")
                .is_some_and(|mode| !matches!(mode.as_str(), Some("shadow" | "enforce")))
            {
                return Err(invalid("gateway_mode must be either shadow or enforce"));
            }
            if body
                .get("context_mode")
                .is_some_and(|mode| !matches!(mode.as_str(), Some("compiled" | "legacy")))
            {
                return Err(invalid(CONTEXT_MODE_MESSAGE));
            }
            if body.get("output_cap_parameter").is_some_and(|name| {
                !matches!(
                    name.as_str(),
                    Some("max_tokens" | "max_completion_tokens" | "none")
                )
            }) {
                return Err(invalid(OUTPUT_CAP_PARAMETER_MESSAGE));
            }
            if let Some(cache) = body.get("prompt_cache") {
                let mode = cache
                    .get("mode")
                    .and_then(Value::as_str)
                    .filter(|mode| PROMPT_CACHE_MODES.contains(mode));
                let Some(mode) = mode else {
                    return Err(invalid(
                        "prompt_cache.mode must be automatic, explicit, unsupported or unknown",
                    ));
                };
                let retention = cache.get("retention").filter(|value| !value.is_null());
                if retention.is_some_and(|value| value.as_str() != Some("24h")) {
                    return Err(invalid("prompt_cache.retention must be 24h"));
                }
                if retention.is_some() && mode != "explicit" {
                    return Err(invalid(
                        "prompt_cache.retention is only available in explicit mode",
                    ));
                }
                if mode == "explicit"
                    && body.get("gateway_mode").and_then(Value::as_str) != Some("enforce")
                {
                    return Err(invalid(
                        "explicit prompt_cache requires gateway_mode=enforce",
                    ));
                }
            }
            let body: DeploymentBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid deployment: {e}")))?;
            non_empty("model_id", &body.model_id)?;
            match (body.token_limit, body.token_window_seconds) {
                (None, None) => {}
                (Some(limit), Some(window)) => {
                    if limit <= 0 {
                        return Err(invalid("token_limit must be greater than 0"));
                    }
                    if window <= 0 {
                        return Err(invalid("token_window_seconds must be greater than 0"));
                    }
                    let Some(max_output_tokens) = body.max_output_tokens else {
                        return Err(invalid(
                            "max_output_tokens must be set when token quota is enabled",
                        ));
                    };
                    // REQ-PLW-020: one response cannot be larger than the whole window, whatever the input is.
                    if max_output_tokens > limit {
                        return Err(invalid(format!(
                            "max_output_tokens ({max_output_tokens}) is larger than token_limit ({limit}): no request can be admitted; lower max_output_tokens to at most {limit} (and leave room for the input), or raise token_limit to at least {max_output_tokens}"
                        )));
                    }
                }
                _ => {
                    return Err(invalid(
                        "token_limit and token_window_seconds must be set together",
                    ));
                }
            }
            if body.max_output_tokens.is_some_and(|limit| limit <= 0) {
                return Err(invalid("max_output_tokens must be greater than 0"));
            }
            if body
                .request_timeout_seconds
                .is_some_and(|seconds| !MODEL_REQUEST_TIMEOUT_SECONDS_RANGE.contains(&seconds))
            {
                return Err(invalid(format!(
                    "request_timeout_seconds must be between {} and {} seconds",
                    MODEL_REQUEST_TIMEOUT_SECONDS_RANGE.start(),
                    MODEL_REQUEST_TIMEOUT_SECONDS_RANGE.end()
                )));
            }
            if body
                .gateway_mode
                .as_deref()
                .is_some_and(|mode| !matches!(mode, "shadow" | "enforce"))
            {
                return Err(invalid("gateway_mode must be either shadow or enforce"));
            }
            if body
                .context_mode
                .as_deref()
                .is_some_and(|mode| !matches!(mode, "compiled" | "legacy"))
            {
                return Err(invalid(CONTEXT_MODE_MESSAGE));
            }
            if body.output_cap_parameter.as_deref().is_some_and(|name| {
                !matches!(name, "max_tokens" | "max_completion_tokens" | "none")
            }) {
                return Err(invalid(OUTPUT_CAP_PARAMETER_MESSAGE));
            }
            if let Some(cache) = &body.prompt_cache {
                if !PROMPT_CACHE_MODES.contains(&cache.mode.as_str()) {
                    return Err(invalid(
                        "prompt_cache.mode must be automatic, explicit, unsupported or unknown",
                    ));
                }
                if cache
                    .retention
                    .as_deref()
                    .is_some_and(|retention| retention != "24h")
                {
                    return Err(invalid("prompt_cache.retention must be 24h"));
                }
                if cache.retention.is_some() && cache.mode != "explicit" {
                    return Err(invalid(
                        "prompt_cache.retention is only available in explicit mode",
                    ));
                }
                if cache.mode == "explicit" && body.gateway_mode.as_deref() != Some("enforce") {
                    return Err(invalid(
                        "explicit prompt_cache requires gateway_mode=enforce",
                    ));
                }
            }
            if let Some(breaker) = &body.provider_circuit_breaker {
                if !CIRCUIT_BREAKER_THRESHOLD_RANGE.contains(&breaker.failure_threshold) {
                    return Err(invalid(format!(
                        "provider_circuit_breaker.failure_threshold must be between {} and {}",
                        CIRCUIT_BREAKER_THRESHOLD_RANGE.start(),
                        CIRCUIT_BREAKER_THRESHOLD_RANGE.end()
                    )));
                }
                if !CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE.contains(&breaker.cooldown_seconds) {
                    return Err(invalid(format!(
                        "provider_circuit_breaker.cooldown_seconds must be between {} and {} seconds",
                        CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE.start(),
                        CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE.end()
                    )));
                }
            }
            if !matches!(
                body.compatibility_profile.as_str(),
                "openai-chat-completions-v1" | "ollama-json-content-v1"
            ) {
                return Err(invalid(format!(
                    "unknown compatibility_profile {}",
                    body.compatibility_profile
                )));
            }
            if body.max_concurrency == 0 {
                return Err(invalid("max_concurrency must be greater than 0"));
            }
            if let Some(skills) = &body.skills {
                let max_chars = skills.get("max_chars").and_then(Value::as_u64).unwrap_or(0);
                let form = skills.get("form").and_then(Value::as_str).unwrap_or("");
                if max_chars == 0 || !matches!(form, "json-call" | "native") {
                    return Err(invalid(
                        "skills needs max_chars > 0 and form json-call or native",
                    ));
                }
                if let Some(notes) = skills.get("notes").filter(|value| !value.is_null()) {
                    let Some(notes) = notes.as_str() else {
                        return Err(invalid("skills.notes must be text"));
                    };
                    let length = notes.chars().count() as u64;
                    if length > 1500 {
                        return Err(invalid("skills.notes is longer than 1500 characters"));
                    }
                    if length * 2 > max_chars {
                        return Err(invalid(
                            "skills.notes is longer than half of skills.max_chars; raise the budget or shorten the notes",
                        ));
                    }
                }
            }
            if let Some(history) = &body.history {
                let max_chars = history
                    .get("max_chars")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if max_chars == 0 || history.as_object().is_none_or(|o| o.len() != 1) {
                    return Err(invalid("history needs exactly max_chars > 0"));
                }
            }
            if let Some(masking) = &body.masking {
                let field = |name: &str| masking.get(name).and_then(Value::as_u64).unwrap_or(0);
                if field("window_rounds") == 0
                    || field("min_chars") == 0
                    || masking.as_object().is_none_or(|o| o.len() != 2)
                {
                    return Err(invalid(
                        "masking needs exactly window_rounds > 0 and min_chars > 0",
                    ));
                }
            }
            if let Some(budget) = &body.input_budget {
                let field = |name: &str| budget.get(name).and_then(Value::as_u64).unwrap_or(0);
                if field("low_chars") == 0
                    || field("high_chars") <= field("low_chars")
                    || budget.as_object().is_none_or(|o| o.len() != 2)
                {
                    return Err(invalid(
                        "input_budget needs exactly low_chars > 0 and high_chars > low_chars",
                    ));
                }
            }
            if let Some(limit) = &body.command_output {
                let max_bytes = limit.get("max_bytes").and_then(Value::as_u64).unwrap_or(0);
                if max_bytes == 0 || limit.as_object().is_none_or(|o| o.len() != 1) {
                    return Err(invalid("command_output needs exactly max_bytes > 0"));
                }
            }
            if !valid_slug(&body.provider) {
                return Err(invalid("deployment.provider must be a provider slug"));
            }
            // What this deployment refers to: its provider, and a skill set when it uses one.
            let mut references = vec![(CatalogKind::Provider, body.provider)];
            if let Some(set) = skill_set_reference(body.skills.as_ref())? {
                references.push((CatalogKind::Skillset, set));
            }
            Ok(references)
        }
        CatalogKind::Profile => {
            let body: ProfileBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid profile: {e}")))?;
            // D17: a profile runs the image the catalog holds, never a reference typed into it. A profile without `image` is not saved,
            // and neither is one that still carries an `image_digest` string.
            if body.image.as_deref().is_none_or(str::is_empty) {
                return Err(invalid(
                    "a profile needs an image: choose one from the organization's images",
                ));
            }
            if !body.image_digest.is_empty() {
                return Err(invalid(
                    "image_digest is no longer accepted in a profile: the image chosen from the organization's images gives the reference",
                ));
            }
            non_empty("service_account", &body.service_account)?;
            if !matches!(body.isolation.as_str(), "standard" | "kata") {
                return Err(invalid(format!(
                    "isolation must be standard or kata, got {}",
                    body.isolation
                )));
            }
            if body.deadline_seconds == 0 {
                return Err(invalid("deadline_seconds must be greater than 0"));
            }
            if body.max_attempts == 0 {
                return Err(invalid("max_attempts must be greater than 0"));
            }
            if body.instructions.as_deref().is_some_and(|text| text.chars().count() > 32_000) {
                return Err(invalid("profile.instructions must not exceed 32000 characters"));
            }
            let mut review_skillsets = std::collections::HashSet::new();
            for pin in &body.review_skillsets {
                if !valid_slug(&pin.skillset) || pin.version == 0 || !review_skillsets.insert((&pin.skillset, pin.version)) {
                    return Err(invalid("profile.review_skillsets must contain unique skillset slugs and positive versions"));
                }
            }
            // managed-agent-operability 6.11 (REQ-MAR-014): a profile without an explicit budget is refused
            // naming the field, not silently saved onto the worker's default -- the live incident's Run
            // 3949c86e spent 1.4M input tokens on a budget nobody chose (profile v70 had no such field).
            let max_model_rounds = body.max_model_rounds
                .ok_or_else(|| invalid("configuration: max_model_rounds must be set explicitly in a profile -- the silent default is no longer accepted"))?;
            let max_tool_calls = body.max_tool_calls
                .ok_or_else(|| invalid("configuration: max_tool_calls must be set explicitly in a profile -- the silent default is no longer accepted"))?;
            if !(1..=128).contains(&max_model_rounds) {
                return Err(invalid("max_model_rounds must be between 1 and 128"));
            }
            if !(1..=4096).contains(&max_tool_calls) {
                return Err(invalid("max_tool_calls must be between 1 and 4096"));
            }
            if body
                .max_provider_attempts
                .is_some_and(|limit| !(1..=100).contains(&limit))
            {
                return Err(invalid("max_provider_attempts must be between 1 and 100"));
            }
            if body.escalation_depth > 1 {
                return Err(invalid("escalation_depth must not exceed 1"));
            }
            if body.provider_retry_delay_seconds > 3600 {
                return Err(invalid("provider_retry_delay_seconds must not exceed 3600"));
            }
            if body.max_model_limit_wait_seconds > 604_800 {
                return Err(invalid(
                    "max_model_limit_wait_seconds must not exceed 604800 (7 days)",
                ));
            }
            let mut external_aliases = std::collections::HashSet::new();
            for binding in &body.external_mcp {
                if !valid_slug(&binding.alias) || !external_aliases.insert(&binding.alias) {
                    return Err(invalid(
                        "profile.external_mcp aliases must be unique valid slugs",
                    ));
                }
                if !valid_slug(&binding.connection) || binding.version < 1 {
                    return Err(invalid(
                        "profile.external_mcp connection must be a catalog slug with a positive version",
                    ));
                }
                if binding.tools.is_empty() || binding.tools.len() > 256 {
                    return Err(invalid(
                        "profile.external_mcp tools must contain between 1 and 256 names",
                    ));
                }
                let mut names = std::collections::HashSet::new();
                for tool in &binding.tools {
                    non_empty("profile.external_mcp.tools[]", tool)?;
                    if tool.len() > 256 || !names.insert(tool) {
                        return Err(invalid(
                            "profile.external_mcp tool names must be unique and at most 256 bytes",
                        ));
                    }
                }
            }
            let mut references = Vec::new();
            if let Some(image) = body.image.as_deref().filter(|value| !value.is_empty()) {
                if !valid_slug(image) {
                    return Err(invalid("profile.image must be the slug of an agent image"));
                }
                references.push((CatalogKind::Image, image.to_owned()));
            }
            if let Some(process) = process_reference(&body.process_ref)? {
                references.push((CatalogKind::Process, process));
            }
            if let Some(advisor) = body
                .advisor_deployment
                .as_deref()
                .filter(|value| !value.is_empty())
            {
                if !valid_slug(advisor) {
                    return Err(invalid(
                        "advisor_deployment must be the slug of a model deployment",
                    ));
                }
                references.push((CatalogKind::Deployment, advisor.to_owned()));
            }
            references.extend(
                body.external_mcp
                    .into_iter()
                    .map(|binding| (CatalogKind::McpConnection, binding.connection)),
            );
            references.extend(body.review_skillsets.into_iter().map(|pin| (CatalogKind::Skillset, pin.skillset)));
            Ok(references)
        }
        CatalogKind::Image => {
            let body: ImageBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid image: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            check_image_reference(&body.reference)?;
            check_tags("stack_tags", &body.stack_tags)?;
            check_tags("tags", &body.tags)?;
            if body.roles.is_empty() {
                return Err(invalid(
                    "an image must name at least one role it serves (explore, propose, coding)",
                ));
            }
            check_tags("roles", &body.roles)?;
            if let Some(role) = body
                .roles
                .iter()
                .find(|role| !IMAGE_ROLES.contains(&role.as_str()))
            {
                return Err(invalid(format!("image role is not supported: {role}")));
            }
            if !valid_slug(&body.registry) {
                return Err(invalid(
                    "image.registry must be the slug of a registry of this organization",
                ));
            }
            Ok(vec![(CatalogKind::Registry, body.registry)])
        }
        CatalogKind::Registry => {
            let body: RegistryBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid registry: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            registry_host(&body.url)?;
            check_registry_login(&body)?;
            if let Some(secret) = &body.secret_ref {
                non_empty("secret_ref.store", &secret.store)?;
                non_empty("secret_ref.name", &secret.name)?;
            }
            for pattern in &body.discovery.repositories {
                if !valid_repository_pattern(pattern) {
                    return Err(invalid(format!(
                        "discovery.repositories: {pattern:?} is not a repository name or pattern (lowercase letters, digits, '.', '_', '-', '/', '*')"
                    )));
                }
            }
            if !body.discovery.use_catalog_api
                && body
                    .discovery
                    .repositories
                    .iter()
                    .any(|name| name.contains('*'))
            {
                return Err(invalid(
                    "discovery.repositories: without the catalog API the names are exact, '*' is not allowed",
                ));
            }
            if let Some(pattern) = body
                .discovery
                .tag_pattern
                .as_deref()
                .filter(|pattern| !pattern.is_empty())
            {
                regex::Regex::new(pattern).map_err(|e| {
                    invalid(format!(
                        "discovery.tag_pattern is not a valid regular expression: {e}"
                    ))
                })?;
            }
            Ok(Vec::new())
        }
        CatalogKind::McpConnection => {
            let body: McpConnectionBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid MCP connection: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            let endpoint = reqwest::Url::parse(&body.endpoint)
                .map_err(|_| invalid("MCP endpoint must be an absolute http(s) URL"))?;
            if !matches!(endpoint.scheme(), "http" | "https")
                || endpoint.host_str().is_none()
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.fragment().is_some()
            {
                return Err(invalid(
                    "MCP endpoint must be an http(s) URL without embedded credentials or fragment",
                ));
            }
            if body.allowed_tools.is_empty() || body.allowed_tools.len() > 256 {
                return Err(invalid(
                    "allowed_tools must contain between 1 and 256 tools",
                ));
            }
            let mut names = std::collections::HashSet::new();
            for tool in &body.allowed_tools {
                non_empty("allowed_tools.name", &tool.name)?;
                if tool.name.len() > 256 || !names.insert(&tool.name) {
                    return Err(invalid(
                        "allowed_tools names must be unique and at most 256 bytes",
                    ));
                }
                if !matches!(tool.effect.as_str(), "read" | "write") {
                    return Err(invalid("allowed_tools.effect must be read or write"));
                }
            }
            if body.discovered_tools.len() > 4096 {
                return Err(invalid("discovered_tools exceeds the 4096 tool limit"));
            }
            if let Some(secret) = &body.secret_ref {
                if secret.store != "platform" || secret.version.is_none() {
                    return Err(invalid(
                        "MCP secret_ref must name a versioned platform secret",
                    ));
                }
                non_empty("secret_ref.name", &secret.name)?;
            }
            let _ = (body.secret_ref, body.health);
            Ok(Vec::new())
        }
        CatalogKind::Process => {
            let body: ProcessDefinitionBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid process definition: {e}")))?;
            if body.stages.is_empty() {
                return Err(invalid("a process definition must name at least one stage"));
            }
            let mut names = std::collections::HashSet::new();
            let mut references = Vec::new();
            for stage in &body.stages {
                non_empty("stages[].name", &stage.name)?;
                if !names.insert(stage.name.clone()) {
                    return Err(invalid(format!("stage name {} is repeated", stage.name)));
                }
                match stage.kind.as_str() {
                    "platform" => {
                        if !stage.variants.is_empty() {
                            return Err(invalid(format!(
                                "platform stage {} must not name skill variants",
                                stage.name
                            )));
                        }
                        if !stage.skills.is_empty() || !stage.tools.is_empty() {
                            return Err(invalid(format!(
                                "platform stage {} must not name skills or tools: it is a deterministic primitive",
                                stage.name
                            )));
                        }
                    }
                    "model" => {
                        if stage.skills.is_empty() {
                            return Err(invalid(format!(
                                "model stage {} must name at least one skill variant",
                                stage.name
                            )));
                        }
                        // REQ-ACI-019: a skill variant names an existing skill
                        // set, checked here by `require_references` the same
                        // way `skills.set` already is; whether a named tool
                        // or a `platform` stage name exists is checked by the
                        // server, which owns those registries (agentgw's tool
                        // list, the controller's primitive list).
                        for skill in &stage.skills {
                            references.push((CatalogKind::Skillset, skill.clone()));
                        }
                        // REQ-ACI-003: a class names a real failure class, and its variant is one this
                        // stage lists -- a variant elsewhere in the catalog is not this stage's to use.
                        for (class, variant) in &stage.variants {
                            if !crate::agent_run::FAILURE_CLASSES.contains(&class.as_str()) {
                                return Err(invalid(format!(
                                    "stage {}: {class} is not a failure class",
                                    stage.name
                                )));
                            }
                            if !stage.skills.contains(variant) {
                                return Err(invalid(format!(
                                    "stage {}: variant {variant} for {class} is not one of the stage's skills",
                                    stage.name
                                )));
                            }
                        }
                    }
                    other => {
                        return Err(invalid(format!(
                            "stage {} kind must be platform or model, got {other}",
                            stage.name
                        )));
                    }
                }
            }
            Ok(references)
        }
        CatalogKind::Assignment => {
            let body: AssignmentBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid assignment: {e}")))?;
            if !matches!(body.effect.as_str(), "allow" | "deny") {
                return Err(invalid(format!(
                    "assignment effect must be allow or deny, got {}",
                    body.effect
                )));
            }
            if !matches!(
                body.scope.kind.as_str(),
                "organization" | "subtree" | "repository"
            ) {
                return Err(invalid(format!(
                    "assignment scope must be organization, subtree or repository, got {}",
                    body.scope.kind
                )));
            }
            if uuid::Uuid::parse_str(&body.scope.id).is_err() {
                return Err(invalid("assignment scope id must be a UUID"));
            }
            if !valid_slug(&body.profile_id) {
                return Err(invalid("assignment.profile_id must be a profile slug"));
            }
            Ok(vec![(CatalogKind::Profile, body.profile_id)])
        }
        CatalogKind::Runtime => {
            let body: RuntimeBody = serde_json::from_value(body.clone())
                .map_err(|e| invalid(format!("invalid runtime: {e}")))?;
            non_empty("profile_id", &body.profile_id)?;
            if !matches!(
                body.role.as_str(),
                "explore" | "coding" | "propose" | "reviewer" | "supervisor"
            ) {
                return Err(invalid(format!("unsupported runtime role {}", body.role)));
            }
            if body.max_concurrency == 0 {
                return Err(invalid("max_concurrency must be greater than 0"));
            }
            if !valid_slug(&body.deployment) {
                return Err(invalid("runtime.deployment must be a deployment slug"));
            }
            Ok(vec![
                (CatalogKind::Profile, body.profile_id),
                (CatalogKind::Deployment, body.deployment),
            ])
        }
    }
}

/// True when the version's body carries the catalog's deletion mark.
fn is_deleted(body: &Value) -> bool {
    body.get("deleted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// What an entity refers to; the same references are checked on write and used to prevent deleting a referenced entity.
fn references_of(kind: CatalogKind, body: &Value) -> Vec<(CatalogKind, String)> {
    validate_body(kind, body).unwrap_or_default()
}

pub struct PostgresModelCatalogRepository {
    pool: PgPool,
}

impl PostgresModelCatalogRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    org_id: Uuid,
    kind: String,
    slug: String,
    version: i32,
    body: Value,
    created_by: String,
    changed_by: String,
    changed_at: DateTime<Utc>,
}

impl Row {
    fn into_entity(self) -> Result<CatalogEntity> {
        Ok(CatalogEntity {
            id: self.id,
            org_id: self.org_id,
            kind: CatalogKind::parse(&self.kind)?,
            slug: self.slug,
            version: self.version,
            body: self.body,
            created_by: self.created_by,
            changed_by: self.changed_by,
            changed_at: self.changed_at,
        })
    }
}

/// The one projection every read shares. A macro, not a runtime `format!`,
/// so each query stays a literal string the compiler can vet.
macro_rules! select_version {
    ($tail:literal) => {
        concat!(
            "SELECT e.id, e.org_id, e.kind, e.slug, v.version, v.body, e.created_by, v.changed_by, v.changed_at \
             FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id ",
            $tail
        )
    };
}

fn db_error(error: sqlx::Error) -> Error {
    Error::Other(error.to_string())
}

/// SQLSTATE of a unique-key violation.
const UNIQUE_VIOLATION: &str = "23505";

/// Appends a version row above every existing one and moves `current_version` to it. The next number is `max(version) + 1`, not
/// `current_version + 1`: a version row above the head (left by a rewound `current_version`) must not turn the write into a
/// duplicate-key error. A lost race on the key is a `Conflict` the caller can retry, never an internal error.
async fn append_version(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    body: &Value,
    actor: &str,
) -> Result<i32> {
    let (next,): (i32,) = sqlx::query_as(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM catalog_entity_version WHERE entity_id = $1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(next)
        .bind(body)
        .bind(actor)
        .execute(&mut **tx)
        .await
        .map_err(|error| match error.as_database_error().and_then(|database| database.code()).as_deref() {
            Some(UNIQUE_VIOLATION) => Error::Conflict(format!("version {next} of catalog entity {id} already exists: reload and retry")),
            _ => db_error(error),
        })?;
    sqlx::query("UPDATE catalog_entity SET current_version = $2 WHERE id = $1")
        .bind(id)
        .bind(next)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(next)
}

impl PostgresModelCatalogRepository {
    /// Entities whose newest version row is not the one `current_version` names, as `(id, kind, slug, current, max)`. Reading only:
    /// the server reports them at start, an operator decides what the right head is.
    pub async fn versions_out_of_step(&self) -> Result<Vec<(Uuid, String, String, i32, i32)>> {
        sqlx::query_as(
            "SELECT e.id, e.kind, e.slug, e.current_version, MAX(v.version)::int FROM catalog_entity e \
             JOIN catalog_entity_version v ON v.entity_id = e.id GROUP BY e.id HAVING MAX(v.version) <> e.current_version ORDER BY e.kind, e.slug",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)
    }
}

/// The deployment probe's stable dependency hash; catalog readiness and edits use the same inputs.
///
/// REQ-PLW-021: the response limit is part of it, because it changes the request every check sends, so an admission is not
/// carried over to a deployment whose limit was changed. A deployment without a limit hashes as it always did, so the
/// admissions of deployments that never set one stay valid. The token limit and its window are not inputs: they decide
/// whether a check can be sent, not what the model does with it.
///
/// The secret is an input by its store and name, not by its version: entering the key again under the same name (a rotation, or the
/// recovery of a lost key) is the same credential for the same account and does not take the admissions of every deployment of
/// the provider away. A key that cannot do the work fails at the first real request, which the failure classes and the breaker
/// handle.
#[allow(clippy::indexing_slicing)]
pub fn verification_hash(deployment: &Value, provider: &Value) -> String {
    hash_subject(
        deployment,
        provider,
        secret_ref_without_version(&provider["secret_ref"]),
    )
}

/// The hash as it was before the version of the secret left it; only [`rehash_standing_checks`] needs it, to find what to move.
#[allow(clippy::indexing_slicing)]
fn legacy_verification_hash(deployment: &Value, provider: &Value) -> String {
    hash_subject(deployment, provider, provider["secret_ref"].clone())
}

fn secret_ref_without_version(secret_ref: &Value) -> Value {
    let mut reference = secret_ref.clone();
    if let Some(fields) = reference.as_object_mut() {
        fields.remove("version");
    }
    reference
}

#[allow(clippy::indexing_slicing)]
fn hash_subject(deployment: &Value, provider: &Value, secret_ref: Value) -> String {
    let mut subject = serde_json::json!({
        "model_id": deployment["model_id"],
        "compatibility_profile": deployment["compatibility_profile"],
        "base_url": provider["base_url"],
        "secret_ref": secret_ref,
    });
    if let Some(limit) = deployment
        .get("max_output_tokens")
        .filter(|limit| !limit.is_null())
    {
        subject["max_output_tokens"] = limit.clone();
    }
    if let Some(cache) = deployment
        .get("prompt_cache")
        .filter(|cache| cache["mode"] != "unknown")
    {
        subject["prompt_cache"] = cache.clone();
    }
    // Canonical, not `to_string`: `serde_json/preserve_order` is enabled in
    // this workspace, so a plain serialization would hash keys in insertion
    // order -- and Postgres `jsonb` hands the same body back in a different
    // order. The hash must identify the configuration, not how it happened to
    // be built (`rehash_standing_checks` compares hashes computed from DB rows).
    let digest = sha2::Sha256::digest(crate::checkpoint::canonical_json_bytes(&subject));
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Moves the standing verification and role admissions of every deployment from the hash it had before the version of the secret left
/// the hash to the hash it has now, so a server that carries this change does not take away a check that is valid today. Only the
/// checks of the current configuration are moved (the history under older hashes stays as it is); a check already stored under the
/// new hash is not overwritten. Safe to run at every start: when nothing is stored under the old hash it does nothing.
pub async fn rehash_standing_checks(pool: &PgPool) -> Result<u64> {
    let rows: Vec<(Uuid, Value, Value)> = sqlx::query_as(
        "SELECT deployment.id, deployment_version.body, provider_version.body
           FROM catalog_entity deployment
           JOIN catalog_entity_version deployment_version ON deployment_version.entity_id = deployment.id AND deployment_version.version = deployment.current_version
           JOIN catalog_entity provider ON provider.org_id = deployment.org_id AND provider.kind = 'provider' AND provider.slug = deployment_version.body->>'provider'
           JOIN catalog_entity_version provider_version ON provider_version.entity_id = provider.id AND provider_version.version = provider.current_version
          WHERE deployment.kind = 'deployment'",
    ).fetch_all(pool).await.map_err(db_error)?;
    let mut moved = 0;
    for (entity_id, deployment, provider) in rows {
        let (old, new) = (
            legacy_verification_hash(&deployment, &provider),
            verification_hash(&deployment, &provider),
        );
        if old == new {
            continue;
        }
        let verification = sqlx::query(
            "UPDATE catalog_verification SET config_hash = $3
              WHERE entity_id = $1 AND config_hash = $2
                AND NOT EXISTS (SELECT 1 FROM catalog_verification kept WHERE kept.entity_id = $1 AND kept.config_hash = $3)",
        ).bind(entity_id).bind(&old).bind(&new).execute(pool).await.map_err(db_error)?;
        let admissions = sqlx::query(
            "UPDATE catalog_role_admission SET config_hash = $3
              WHERE entity_id = $1 AND config_hash = $2
                AND NOT EXISTS (SELECT 1 FROM catalog_role_admission kept WHERE kept.entity_id = $1 AND kept.config_hash = $3 AND kept.role = catalog_role_admission.role)",
        ).bind(entity_id).bind(&old).bind(&new).execute(pool).await.map_err(db_error)?;
        moved += verification.rows_affected() + admissions.rows_affected();
    }
    Ok(moved)
}

impl PostgresModelCatalogRepository {
    async fn require_review_skillset_versions(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        kind: CatalogKind,
        body: &Value,
    ) -> Result<()> {
        if kind != CatalogKind::Profile {
            return Ok(());
        }
        let profile: ProfileBody = serde_json::from_value(body.clone())
            .map_err(|error| invalid(format!("invalid profile: {error}")))?;
        for pin in profile.review_skillsets {
            let found: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM catalog_entity entity JOIN catalog_entity_version version ON version.entity_id = entity.id WHERE entity.org_id = $1 AND entity.kind = 'skillset' AND entity.slug = $2 AND version.version = $3 AND NOT COALESCE((version.body->>'deleted')::boolean, false))",
            )
            .bind(org_id)
            .bind(&pin.skillset)
            .bind(i32::try_from(pin.version).map_err(|_| invalid("profile.review_skillsets version is too large"))?)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
            if !found {
                return Err(invalid(format!("skillset {}@{} does not exist in this organization", pin.skillset, pin.version)));
            }
        }
        Ok(())
    }

    async fn require_references(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        references: Vec<(CatalogKind, String)>,
    ) -> Result<()> {
        for (kind, slug) in references {
            let found: Option<(Value,)> = sqlx::query_as(
                "SELECT v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
                  WHERE e.org_id = $1 AND e.kind = $2 AND e.slug = $3",
            )
                .bind(org_id)
                .bind(kind.as_str())
                .bind(&slug)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
            match found {
                None => {
                    return Err(invalid(format!(
                        "{} {slug} does not exist in this organization",
                        kind.as_str()
                    )));
                }
                // REQ-MCC-002: a deleted entity is not something a new reference may point at.
                Some((body,)) if is_deleted(&body) => {
                    return Err(Error::Conflict(format!(
                        "{} {slug} is deleted",
                        kind.as_str()
                    )));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// REQ-ARI-001: a stack tag of an image comes from the organization's dictionary. The message names the tag and lists the
    /// dictionary, so a typo (`rustt`) is seen for what it is.
    async fn require_stack_tags(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        kind: CatalogKind,
        body: &Value,
    ) -> Result<()> {
        if kind != CatalogKind::Image {
            return Ok(());
        }
        let wanted: Vec<&str> = body
            .get("stack_tags")
            .and_then(Value::as_array)
            .map(|tags| tags.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if wanted.is_empty() {
            return Ok(());
        }
        let (known,): (Vec<String>,) =
            sqlx::query_as("SELECT stack_tags FROM organization WHERE id = $1")
                .bind(org_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?
                .ok_or_else(|| Error::NotFound(format!("organization {org_id}")))?;
        if let Some(tag) = wanted.iter().find(|tag| !known.iter().any(|k| k == *tag)) {
            return Err(invalid(format!(
                "stack tag {tag} is not in this organization's stack tag dictionary ({}); an administrator adds it there first",
                known.join(", ")
            )));
        }
        Ok(())
    }

    /// REQ-ARI-002 / REQ-ARI-006: the registry an image names is one of this organization's, is on, and is the host of the
    /// reference. An edit that keeps the reference is allowed on a registry that has been switched off since.
    async fn require_image_registry(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        kind: CatalogKind,
        body: &Value,
        previous: Option<&Value>,
    ) -> Result<()> {
        if kind != CatalogKind::Image {
            return Ok(());
        }
        let slug = body
            .get("registry")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (registry,): (Value,) = sqlx::query_as(
            "SELECT v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
              WHERE e.org_id = $1 AND e.kind = 'registry' AND e.slug = $2",
        )
            .bind(org_id)
            .bind(slug)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
        let reference_kept = previous.is_some_and(|previous| {
            previous.get("reference") == body.get("reference")
                && previous.get("registry") == body.get("registry")
        });
        check_image_against_registry(body, slug, &registry, !reference_kept)
    }

    /// REQ-ARI-003: a profile runs only in roles its image serves. Two writes can break that -- a runtime that gives a profile a role its image
    /// does not list, and a profile that moves to an image which does not list a role a runtime already gives it -- and both are refused,
    /// naming the role and the image.
    async fn require_image_roles(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        org_id: Uuid,
        kind: CatalogKind,
        slug: &str,
        body: &Value,
    ) -> Result<()> {
        let current = |kind: &'static str, slug: String| {
            sqlx::query_as::<_, (Value,)>(
                "SELECT v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
                  WHERE e.org_id = $1 AND e.kind = $2 AND e.slug = $3",
            ).bind(org_id).bind(kind).bind(slug)
        };
        let roles_of = |image: &Value| -> Vec<String> { strings_of(image, "roles") };
        match kind {
            CatalogKind::Runtime => {
                let (Some(profile_slug), Some(role)) = (
                    body.get("profile_id").and_then(Value::as_str),
                    body.get("role").and_then(Value::as_str),
                ) else {
                    return Ok(());
                };
                let Some((profile,)) = current("profile", profile_slug.to_owned())
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(db_error)?
                else {
                    return Ok(());
                };
                let Some(image_slug) = profile
                    .get("image")
                    .and_then(Value::as_str)
                    .filter(|slug| !slug.is_empty())
                else {
                    return Ok(());
                };
                let Some((image,)) = current("image", image_slug.to_owned())
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(db_error)?
                else {
                    return Ok(());
                };
                if !roles_of(&image).iter().any(|r| r == role) {
                    return Err(invalid(format!(
                        "profile {profile_slug} runs image {image_slug}, which serves {} but not {role}: choose an image for the {role} role or another profile",
                        roles_of(&image).join(", ")
                    )));
                }
            }
            CatalogKind::Profile => {
                let Some(image_slug) = body
                    .get("image")
                    .and_then(Value::as_str)
                    .filter(|slug| !slug.is_empty())
                else {
                    return Ok(());
                };
                let Some((image,)) = current("image", image_slug.to_owned())
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(db_error)?
                else {
                    return Ok(());
                };
                let roles = roles_of(&image);
                let runtimes: Vec<(String, Value)> = sqlx::query_as(
                    "SELECT e.slug, v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
                      WHERE e.org_id = $1 AND e.kind = 'runtime'",
                ).bind(org_id).fetch_all(&mut **tx).await.map_err(db_error)?;
                for (runtime_slug, runtime) in runtimes {
                    let role = runtime
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !is_deleted(&runtime)
                        && runtime.get("profile_id").and_then(Value::as_str) == Some(slug)
                        && !roles.iter().any(|r| r == role)
                    {
                        return Err(invalid(format!(
                            "runtime {runtime_slug} gives profile {slug} the {role} role, which image {image_slug} does not serve (it serves {})",
                            roles.join(", ")
                        )));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn bump_revision(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<()> {
        sqlx::query("UPDATE catalog_revision SET revision = revision + 1 WHERE id = 1")
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        Ok(())
    }
}

#[async_trait]
impl ModelCatalogRepository for PostgresModelCatalogRepository {
    async fn create(
        &self,
        org_id: Uuid,
        kind: CatalogKind,
        slug: &str,
        body: &Value,
        actor: &str,
    ) -> Result<CatalogEntity> {
        if !valid_slug(slug) {
            return Err(invalid(
                "slug must be 1-63 characters of lowercase letters, digits and dashes, not starting with a dash",
            ));
        }
        let references = validate_body(kind, body)?;
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        self.require_references(&mut tx, org_id, references).await?;
        self.require_review_skillset_versions(&mut tx, org_id, kind, body).await?;
        self.require_stack_tags(&mut tx, org_id, kind, body).await?;
        self.require_image_registry(&mut tx, org_id, kind, body, None)
            .await?;
        self.require_image_roles(&mut tx, org_id, kind, slug, body)
            .await?;
        let inserted: std::result::Result<(Uuid,), sqlx::Error> =
            sqlx::query_as("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, $2, $3, 1, $4) RETURNING id")
                .bind(org_id)
                .bind(kind.as_str())
                .bind(slug)
                .bind(actor)
                .fetch_one(&mut *tx)
                .await;
        let (id,) = match inserted {
            Ok(row) => row,
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                return Err(Error::Conflict(format!(
                    "{} {slug} already exists in this organization",
                    kind.as_str()
                )));
            }
            Err(e) => return Err(db_error(e)),
        };
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, $3)")
            .bind(id)
            .bind(body)
            .bind(actor)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        Self::bump_revision(&mut tx).await?;
        tx.commit().await.map_err(db_error)?;
        self.get(id).await
    }

    async fn new_version(
        &self,
        id: Uuid,
        expected_version: i32,
        body: &Value,
        actor: &str,
    ) -> Result<CatalogEntity> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let head: Option<(Uuid, String, i32, String)> = sqlx::query_as("SELECT org_id, kind, current_version, slug FROM catalog_entity WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        let (org_id, kind, current, slug) =
            head.ok_or_else(|| Error::NotFound(format!("catalog entity {id}")))?;
        let kind = CatalogKind::parse(&kind)?;
        if current != expected_version {
            return Err(Error::Conflict(format!(
                "the entity is at version {current}, not {expected_version}: reload and retry"
            )));
        }
        let references = validate_body(kind, body)?;
        self.require_references(&mut tx, org_id, references).await?;
        self.require_review_skillset_versions(&mut tx, org_id, kind, body).await?;
        self.require_stack_tags(&mut tx, org_id, kind, body).await?;
        let (previous,): (Value,) = sqlx::query_as(
            "SELECT body FROM catalog_entity_version WHERE entity_id = $1 AND version = $2",
        )
        .bind(id)
        .bind(current)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if kind == CatalogKind::Profile {
            let previous_identity = previous.get("agent_identity_id").and_then(Value::as_str);
            let next_identity = body.get("agent_identity_id").and_then(Value::as_str);
            if previous_identity.is_some() && previous_identity != next_identity {
                return Err(Error::InvalidInput(
                    "agent_identity_id is immutable after a profile is registered".into(),
                ));
            }
        }
        self.require_image_registry(&mut tx, org_id, kind, body, Some(&previous))
            .await?;
        self.require_image_roles(&mut tx, org_id, kind, &slug, body)
            .await?;
        append_version(&mut tx, id, body, actor).await?;
        Self::bump_revision(&mut tx).await?;
        tx.commit().await.map_err(db_error)?;
        self.get(id).await
    }

    async fn get(&self, id: Uuid) -> Result<CatalogEntity> {
        let row: Option<Row> = sqlx::query_as(select_version!(
            "WHERE e.id = $1 AND v.version = e.current_version"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        row.ok_or_else(|| Error::NotFound(format!("catalog entity {id}")))?
            .into_entity()
    }

    async fn get_version(&self, id: Uuid, version: i32) -> Result<CatalogEntity> {
        let row: Option<Row> =
            sqlx::query_as(select_version!("WHERE e.id = $1 AND v.version = $2"))
                .bind(id)
                .bind(version)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
        row.ok_or_else(|| Error::NotFound(format!("catalog entity {id} version {version}")))?
            .into_entity()
    }

    async fn history(&self, id: Uuid) -> Result<Vec<CatalogEntity>> {
        let rows: Vec<Row> =
            sqlx::query_as(select_version!("WHERE e.id = $1 ORDER BY v.version DESC"))
                .bind(id)
                .fetch_all(&self.pool)
                .await
                .map_err(db_error)?;
        if rows.is_empty() {
            return Err(Error::NotFound(format!("catalog entity {id}")));
        }
        rows.into_iter().map(Row::into_entity).collect()
    }

    async fn list(
        &self,
        org_id: Option<Uuid>,
        kind: Option<CatalogKind>,
    ) -> Result<Vec<CatalogEntity>> {
        let rows: Vec<Row> = sqlx::query_as(select_version!(
            "WHERE v.version = e.current_version AND COALESCE((v.body->>'deleted')::boolean, false) = false \
             AND ($1::uuid IS NULL OR e.org_id = $1) AND ($2::text IS NULL OR e.kind = $2) ORDER BY e.kind, e.slug"
        ))
        .bind(org_id)
        .bind(kind.map(CatalogKind::as_str))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.into_iter().map(Row::into_entity).collect()
    }

    async fn list_with_deleted(
        &self,
        org_id: Option<Uuid>,
        kind: Option<CatalogKind>,
    ) -> Result<Vec<CatalogEntity>> {
        let rows: Vec<Row> = sqlx::query_as(select_version!(
            "WHERE v.version = e.current_version AND ($1::uuid IS NULL OR e.org_id = $1) AND ($2::text IS NULL OR e.kind = $2) ORDER BY e.kind, e.slug"
        ))
        .bind(org_id)
        .bind(kind.map(CatalogKind::as_str))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.into_iter().map(Row::into_entity).collect()
    }

    async fn delete(&self, id: Uuid, expected_version: i32, actor: &str) -> Result<CatalogEntity> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let head: Option<(Uuid, String, String, i32)> = sqlx::query_as("SELECT org_id, kind, slug, current_version FROM catalog_entity WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        let (org_id, kind, slug, current) =
            head.ok_or_else(|| Error::NotFound(format!("catalog entity {id}")))?;
        let kind = CatalogKind::parse(&kind)?;
        if current != expected_version {
            return Err(Error::Conflict(format!(
                "the entity is at version {current}, not {expected_version}: reload and retry"
            )));
        }
        let (body,): (Value,) = sqlx::query_as(
            "SELECT body FROM catalog_entity_version WHERE entity_id = $1 AND version = $2",
        )
        .bind(id)
        .bind(current)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if is_deleted(&body) {
            return Err(Error::Conflict(format!(
                "{} {slug} is already deleted",
                kind.as_str()
            )));
        }
        // REQ-MCC-003: what still refers to it. The same reading of "refers" as when an entity is written, over the current
        // entities that are not deleted; an assignment is referred to by nothing.
        let others: Vec<(Uuid, String, String, Value)> = sqlx::query_as(
            "SELECT e.id, e.kind, e.slug, v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
              WHERE e.org_id = $1 AND e.id <> $2",
        )
            .bind(org_id)
            .bind(id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
        let mut referrers: Vec<String> = Vec::new();
        for (_, other_kind, other_slug, other_body) in &others {
            let Ok(other_kind) = CatalogKind::parse(other_kind) else {
                continue;
            };
            if is_deleted(other_body) {
                continue;
            }
            if references_of(other_kind, other_body)
                .iter()
                .any(|(ref_kind, ref_slug)| *ref_kind == kind && *ref_slug == slug)
            {
                referrers.push(format!("{} {other_slug}", other_kind.as_str()));
            }
        }
        // A run under way on a profile or deployment is a reference too: deleting what it runs on would pull the model from under it.
        let under_way = crate::agent_run::run_under_way_sql("run", true);
        let live_runs: i64 = match kind {
            CatalogKind::Profile => sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM agent_run run WHERE run.profile_id = $1 AND {under_way}"))).bind(&slug).fetch_one(&mut *tx).await,
            CatalogKind::Deployment => sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM agent_run run WHERE run.deployment_catalog_entity_id = $1 AND {under_way}"))).bind(id).fetch_one(&mut *tx).await,
            CatalogKind::Runtime => {
                let (profile, deployment) = (body.get("profile_id").and_then(Value::as_str).unwrap_or_default().to_owned(), body.get("deployment").and_then(Value::as_str).unwrap_or_default().to_owned());
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM agent_run run JOIN catalog_entity dep ON dep.id = run.deployment_catalog_entity_id
                      WHERE run.profile_id = $1 AND dep.org_id = $2 AND dep.slug = $3 AND {under_way}"
                ))).bind(profile).bind(org_id).bind(deployment).fetch_one(&mut *tx).await
            }
            _ => Ok(0),
        }.map_err(db_error)?;
        if live_runs > 0 {
            referrers.push(format!("{live_runs} run(s) under way"));
        }
        if !referrers.is_empty() {
            return Err(Error::Conflict(format!(
                "{} {slug} is referred to by: {}",
                kind.as_str(),
                referrers.join(", ")
            )));
        }
        let mut deleted_body = body;
        if let Some(object) = deleted_body.as_object_mut() {
            object.insert("deleted".to_owned(), Value::Bool(true));
        }
        append_version(&mut tx, id, &deleted_body, actor).await?;
        Self::bump_revision(&mut tx).await?;
        tx.commit().await.map_err(db_error)?;
        self.get(id).await
    }

    async fn revision(&self) -> Result<i64> {
        let (revision,): (i64,) =
            sqlx::query_as("SELECT revision FROM catalog_revision WHERE id = 1")
                .fetch_one(&self.pool)
                .await
                .map_err(db_error)?;
        Ok(revision)
    }

    async fn stack_tags(&self, org_id: Uuid) -> Result<Vec<String>> {
        let row: Option<(Vec<String>,)> =
            sqlx::query_as("SELECT stack_tags FROM organization WHERE id = $1")
                .bind(org_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
        let (mut tags,) = row.ok_or_else(|| Error::NotFound(format!("organization {org_id}")))?;
        tags.sort();
        Ok(tags)
    }

    async fn set_stack_tags(&self, org_id: Uuid, tags: &[String]) -> Result<Vec<String>> {
        check_tags("stack tag dictionary", tags)?;
        let mut sorted = tags.to_vec();
        sorted.sort();
        let updated = sqlx::query("UPDATE organization SET stack_tags = $2 WHERE id = $1")
            .bind(org_id)
            .bind(&sorted)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        if updated.rows_affected() == 0 {
            return Err(Error::NotFound(format!("organization {org_id}")));
        }
        Ok(sorted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The revision is one row for the whole catalog, and every test in this
    /// binary shares one database; tests that write take turns so the
    /// revision assertions are about their own writes.
    pub(super) static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Slugs are global, so a test starts from an empty catalog. Safe because
    /// tests here run one at a time and the database is this binary's own.
    pub(super) async fn reset(pool: &PgPool) {
        sqlx::query("TRUNCATE catalog_entity_version, catalog_entity CASCADE")
            .execute(pool)
            .await
            .unwrap();
    }

    pub(super) async fn org(pool: &PgPool) -> Uuid {
        let id = Uuid::new_v4();
        let slug = format!("org_{}", id.simple());
        sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $4::ltree)")
            .bind(id)
            .bind(&slug)
            .bind(&slug)
            .bind(&slug)
            .execute(pool)
            .await
            .unwrap();
        id
    }

    fn provider(url: &str) -> Value {
        json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": url, "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true})
    }

    fn deployment(provider: &str, model: &str) -> Value {
        json!({"provider": provider, "model_id": model, "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call"}, "capabilities": ["tool_calling"], "max_concurrency": 1, "enabled": true})
    }

    /// context-ab-eval REQ-CAB-001: `context_mode` is `compiled` or `legacy`; a deployment without it is valid and means `compiled`; any
    /// other value, and an explicit null, is refused with the name of the setting, through the validator and through the repository.
    #[tokio::test]
    async fn deployment_context_mode_accepts_the_two_arms_and_rejects_anything_else() -> Result<()>
    {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;
        let body = deployment("ollama", "qwen");
        assert!(
            validate_body(CatalogKind::Deployment, &body).is_ok(),
            "no setting is valid"
        );
        for (slug, mode) in [("compiled-arm", "compiled"), ("legacy-arm", "legacy")] {
            let mut arm = body.clone();
            arm["context_mode"] = json!(mode);
            assert!(validate_body(CatalogKind::Deployment, &arm).is_ok());
            let created = repo
                .create(org, CatalogKind::Deployment, slug, &arm, "alice")
                .await?;
            assert_eq!(created.body.get("context_mode"), Some(&json!(mode)));
        }
        for (slug, mode) in [("other-arm", json!("other")), ("null-arm", Value::Null)] {
            let mut invalid = body.clone();
            invalid["context_mode"] = mode;
            let error = validate_body(CatalogKind::Deployment, &invalid)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("context_mode")
                    && error.contains("compiled")
                    && error.contains("legacy"),
                "{error}"
            );
            let error = repo
                .create(org, CatalogKind::Deployment, slug, &invalid, "alice")
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("context_mode"), "{error}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn deployment_gateway_mode_defaults_to_shadow_and_rejects_unknown_modes() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;
        let body = deployment("ollama", "qwen");
        assert!(validate_body(CatalogKind::Deployment, &body).is_ok());
        let created = repo
            .create(org, CatalogKind::Deployment, "shadow", &body, "alice")
            .await?;
        assert_eq!(created.body.get("gateway_mode"), None);
        for mode in [json!("observe"), Value::Null] {
            let mut invalid = body.clone();
            invalid["gateway_mode"] = mode;
            let error = validate_body(CatalogKind::Deployment, &invalid)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("gateway_mode")
                    && error.contains("shadow")
                    && error.contains("enforce"),
                "{error}"
            );
        }
        let mut enforce = body;
        enforce["gateway_mode"] = json!("enforce");
        assert!(validate_body(CatalogKind::Deployment, &enforce).is_ok());
        Ok(())
    }

    /// REQ-MGW-006: the name of the response limit is one of three, absent means `max_tokens`, anything else is refused with the choices named,
    /// and the setting is kept as typed in the version the catalog stores.
    #[tokio::test]
    async fn deployment_output_cap_parameter_accepts_three_names_and_refuses_the_rest() -> Result<()>
    {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;
        let body = deployment("ollama", "qwen");
        assert!(
            validate_body(CatalogKind::Deployment, &body).is_ok(),
            "a deployment without the setting stays valid"
        );
        for name in ["max_tokens", "max_completion_tokens", "none"] {
            let mut named = body.clone();
            named["output_cap_parameter"] = json!(name);
            let created = repo
                .create(
                    org,
                    CatalogKind::Deployment,
                    &format!("cap-{name}").replace('_', "-"),
                    &named,
                    "alice",
                )
                .await?;
            assert_eq!(created.body["output_cap_parameter"], json!(name));
        }
        for value in [
            json!("max_output_tokens"),
            json!(""),
            json!("None"),
            Value::Null,
            json!(5),
            json!(["none"]),
        ] {
            let mut invalid = body.clone();
            invalid["output_cap_parameter"] = value.clone();
            let error = validate_body(CatalogKind::Deployment, &invalid)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("output_cap_parameter")
                    && error.contains("max_tokens")
                    && error.contains("max_completion_tokens")
                    && error.contains("none"),
                "{value}: {error}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn deployment_prompt_cache_modes_are_bounded_and_explicit_retention_requires_gateway_enforcement()
    -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;

        let base = deployment("ollama", "qwen");
        assert!(
            validate_body(CatalogKind::Deployment, &base).is_ok(),
            "legacy deployment defaults to unknown without a cache claim"
        );
        for mode in PROMPT_CACHE_MODES {
            let mut configured = base.clone();
            configured["prompt_cache"] = json!({ "mode": mode });
            if mode == "explicit" {
                configured["gateway_mode"] = json!("enforce");
                configured["prompt_cache"]["retention"] = json!("24h");
            }
            let created = repo
                .create(
                    org,
                    CatalogKind::Deployment,
                    &format!("cache-{mode}"),
                    &configured,
                    "alice",
                )
                .await?;
            assert_eq!(created.body["prompt_cache"]["mode"], json!(mode));
        }

        let mut explicit_shadow = base.clone();
        explicit_shadow["prompt_cache"] = json!({ "mode": "explicit" });
        assert!(
            validate_body(CatalogKind::Deployment, &explicit_shadow)
                .unwrap_err()
                .to_string()
                .contains("gateway_mode=enforce")
        );
        for invalid in [
            json!("best-effort"),
            json!(null),
            json!(24),
            json!(["automatic"]),
        ] {
            let mut configured = base.clone();
            configured["prompt_cache"] = json!({ "mode": invalid });
            assert!(
                validate_body(CatalogKind::Deployment, &configured)
                    .unwrap_err()
                    .to_string()
                    .contains("prompt_cache.mode")
            );
        }
        let mut bad_retention = base.clone();
        bad_retention["gateway_mode"] = json!("enforce");
        bad_retention["prompt_cache"] = json!({ "mode": "explicit", "retention": "12h" });
        assert!(
            validate_body(CatalogKind::Deployment, &bad_retention)
                .unwrap_err()
                .to_string()
                .contains("retention must be 24h")
        );
        let mut auto_retention = base;
        auto_retention["prompt_cache"] = json!({ "mode": "automatic", "retention": "24h" });
        assert!(
            validate_body(CatalogKind::Deployment, &auto_retention)
                .unwrap_err()
                .to_string()
                .contains("only available in explicit mode")
        );
        Ok(())
    }

    /// A deployment carries the worker's silence limit for its model: a whole number of seconds from ten to an hour, kept as typed
    /// through the catalog; a deployment that sets none stays valid (the worker then waits 180 s).
    #[tokio::test]
    async fn a_deployments_request_timeout_is_a_bounded_whole_number_of_seconds_and_round_trips()
    -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;

        let mut slow = deployment("ollama", "qwen");
        slow["request_timeout_seconds"] = json!(900);
        let created = repo
            .create(org, CatalogKind::Deployment, "slow", &slow, "alice")
            .await?;
        assert_eq!(created.body["request_timeout_seconds"], 900);
        assert_eq!(repo.get(created.id).await?.body, slow);
        assert!(
            validate_body(CatalogKind::Deployment, &deployment("ollama", "qwen")).is_ok(),
            "none set is valid"
        );
        for seconds in [10, 3600] {
            let mut body = deployment("ollama", "qwen");
            body["request_timeout_seconds"] = json!(seconds);
            assert!(
                validate_body(CatalogKind::Deployment, &body).is_ok(),
                "{seconds} s is within the bounds"
            );
        }
        for (label, value) in [
            ("below the lower bound", json!(9)),
            ("zero", json!(0)),
            ("negative", json!(-5)),
            ("above the upper bound", json!(3601)),
            ("fractional", json!(180.5)),
            ("a string", json!("180")),
            ("null-like text", json!("")),
        ] {
            let mut body = deployment("ollama", "qwen");
            body["request_timeout_seconds"] = value;
            assert!(
                validate_body(CatalogKind::Deployment, &body).is_err(),
                "{label} must be rejected"
            );
        }
        Ok(())
    }

    /// A server that carries the new hash moves the checks that are valid today to it, so they are not lost by the deploy; checks of
    /// older configurations stay as history, a check already stored under the new hash is not overwritten, and a second run moves nothing.
    #[tokio::test]
    async fn the_checks_valid_today_move_to_the_new_hash_and_nothing_else_does() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let mut provider_body = provider("http://ollama:11434/v1");
        provider_body["secret_ref"] = json!({"store": "platform", "name": "key", "version": 4});
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider_body,
            "alice",
        )
        .await?;
        let deployment_body = deployment("ollama", "qwen");
        let entity = repo
            .create(
                org,
                CatalogKind::Deployment,
                "qwen",
                &deployment_body,
                "alice",
            )
            .await?;
        let (old, new) = (
            super::legacy_verification_hash(&deployment_body, &provider_body),
            super::verification_hash(&deployment_body, &provider_body),
        );
        assert_ne!(
            old, new,
            "precondition: the version is in the old hash only"
        );
        let older = super::legacy_verification_hash(&deployment_body, &{
            let mut p = provider_body.clone();
            p["secret_ref"]["version"] = json!(3);
            p
        });
        let verification = |hash: &str| {
            let (pool, id, hash) = (pool.clone(), entity.id, hash.to_owned());
            async move {
                sqlx::query("INSERT INTO catalog_verification (entity_id, config_hash, ok, checks, checked_by) VALUES ($1, $2, true, '[]'::jsonb, 'alice')").bind(id).bind(hash).execute(&pool).await.unwrap();
            }
        };
        let admission = |hash: &str, role: &str| {
            let (pool, id, hash, role) =
                (pool.clone(), entity.id, hash.to_owned(), role.to_owned());
            async move {
                sqlx::query("INSERT INTO catalog_role_admission (entity_id, config_hash, role, ok, checked_by, required, passed, status) VALUES ($1, $2, $3, true, 'alice', 3, 3, 'admitted')").bind(id).bind(hash).bind(role).execute(&pool).await.unwrap();
            }
        };
        verification(&old).await;
        verification(&older).await;
        admission(&old, "propose").await;
        admission(&old, "coding").await;
        admission(&new, "coding").await; // already there under the new hash: kept as it is
        let count = |table: &'static str, hash: &str| {
            let (pool, id, hash) = (pool.clone(), entity.id, hash.to_owned());
            async move {
                sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table} WHERE entity_id = $1 AND config_hash = $2"
                )))
                .bind(id)
                .bind(hash)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        let moved = super::rehash_standing_checks(&pool).await?;
        assert_eq!(
            moved, 2,
            "the verification and the propose admission moved; the coding admission already had the new hash"
        );
        assert_eq!(
            (
                count("catalog_verification", &new).await,
                count("catalog_verification", &old).await,
                count("catalog_verification", &older).await
            ),
            (1, 0, 1),
            "history of an older configuration stays"
        );
        assert_eq!(
            (
                count("catalog_role_admission", &new).await,
                count("catalog_role_admission", &old).await
            ),
            (2, 1),
            "propose moved, the coding admission under the new hash was not overwritten and the old one stays beside it"
        );
        assert_eq!(
            super::rehash_standing_checks(&pool).await?,
            0,
            "a second run has nothing to move"
        );
        Ok(())
    }

    /// plw 4.48 (REQ-PLW-017): the breaker of a deployment is a threshold of 1..100 and a cooldown of 1..3600 seconds, both or
    /// neither; absent or null leaves the breaker off; it round-trips through the catalog.
    #[tokio::test]
    async fn a_deployments_circuit_breaker_is_two_bounded_whole_numbers_and_round_trips()
    -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;

        let mut guarded = deployment("ollama", "qwen");
        guarded["provider_circuit_breaker"] =
            json!({"failure_threshold": 3, "cooldown_seconds": 300});
        let created = repo
            .create(org, CatalogKind::Deployment, "guarded", &guarded, "alice")
            .await?;
        assert_eq!(
            created.body["provider_circuit_breaker"],
            json!({"failure_threshold": 3, "cooldown_seconds": 300})
        );
        assert_eq!(repo.get(created.id).await?.body, guarded);
        assert!(
            validate_body(CatalogKind::Deployment, &deployment("ollama", "qwen")).is_ok(),
            "no breaker is valid"
        );
        let mut off = deployment("ollama", "qwen");
        off["provider_circuit_breaker"] = json!(null);
        assert!(
            validate_body(CatalogKind::Deployment, &off).is_ok(),
            "null leaves the breaker off"
        );
        for (threshold, cooldown) in [(1, 1), (100, 3600)] {
            let mut body = deployment("ollama", "qwen");
            body["provider_circuit_breaker"] =
                json!({"failure_threshold": threshold, "cooldown_seconds": cooldown});
            assert!(
                validate_body(CatalogKind::Deployment, &body).is_ok(),
                "{threshold}/{cooldown} is within the bounds"
            );
        }
        for (label, value) in [
            (
                "threshold zero",
                json!({"failure_threshold": 0, "cooldown_seconds": 300}),
            ),
            (
                "threshold above 100",
                json!({"failure_threshold": 101, "cooldown_seconds": 300}),
            ),
            (
                "cooldown zero",
                json!({"failure_threshold": 3, "cooldown_seconds": 0}),
            ),
            (
                "cooldown above an hour",
                json!({"failure_threshold": 3, "cooldown_seconds": 3601}),
            ),
            (
                "fractional threshold",
                json!({"failure_threshold": 2.5, "cooldown_seconds": 300}),
            ),
            ("a threshold alone", json!({"failure_threshold": 3})),
            ("a cooldown alone", json!({"cooldown_seconds": 300})),
            (
                "an unknown field",
                json!({"failure_threshold": 3, "cooldown_seconds": 300, "half_open_probes": 2}),
            ),
            ("empty object", json!({})),
            ("a number", json!(3)),
        ] {
            let mut body = deployment("ollama", "qwen");
            body["provider_circuit_breaker"] = value;
            assert!(
                validate_body(CatalogKind::Deployment, &body).is_err(),
                "{label} must be rejected"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn deployment_quota_is_validated_and_round_trips_through_catalog() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://ollama:11434/v1"),
            "alice",
        )
        .await?;

        let mut configured = deployment("ollama", "qwen");
        configured["token_limit"] = json!(10_000);
        configured["token_window_seconds"] = json!(3600);
        configured["max_output_tokens"] = json!(512);
        let created = repo
            .create(org, CatalogKind::Deployment, "qwen", &configured, "alice")
            .await?;
        assert_eq!(created.body["token_limit"], 10_000);
        assert_eq!(created.body["token_window_seconds"], 3600);
        assert_eq!(created.body["max_output_tokens"], 512);
        assert_eq!(repo.get(created.id).await?.body, configured);

        let disabled = deployment("ollama", "qwen");
        assert!(validate_body(CatalogKind::Deployment, &disabled).is_ok());
        // A response as large as the whole limit is not larger than it; the refusal of a larger one names both numbers.
        let mut equal = deployment("ollama", "qwen");
        equal.as_object_mut().unwrap().extend(
            json!({"token_limit": 8192, "token_window_seconds": 1800, "max_output_tokens": 8192})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(validate_body(CatalogKind::Deployment, &equal).is_ok());
        let mut larger = deployment("ollama", "qwen");
        larger.as_object_mut().unwrap().extend(
            json!({"token_limit": 8192, "token_window_seconds": 1800, "max_output_tokens": 16364})
                .as_object()
                .unwrap()
                .clone(),
        );
        let message = validate_body(CatalogKind::Deployment, &larger)
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("16364") && message.contains("8192"),
            "{message}"
        );

        for (label, invalid_body) in [
            ("partial quota", json!({"token_limit": 100})),
            ("partial window", json!({"token_window_seconds": 60})),
            (
                "zero limit",
                json!({"token_limit": 0, "token_window_seconds": 60, "max_output_tokens": 10}),
            ),
            (
                "negative limit",
                json!({"token_limit": -1, "token_window_seconds": 60, "max_output_tokens": 10}),
            ),
            (
                "zero window",
                json!({"token_limit": 100, "token_window_seconds": 0, "max_output_tokens": 10}),
            ),
            (
                "negative window",
                json!({"token_limit": 100, "token_window_seconds": -1, "max_output_tokens": 10}),
            ),
            (
                "missing output cap",
                json!({"token_limit": 100, "token_window_seconds": 60}),
            ),
            (
                "zero output cap",
                json!({"token_limit": 100, "token_window_seconds": 60, "max_output_tokens": 0}),
            ),
            (
                "output cap larger than the whole limit",
                json!({"token_limit": 8192, "token_window_seconds": 1800, "max_output_tokens": 16364}),
            ),
            ("negative output cap", json!({"max_output_tokens": -1})),
            (
                "fractional limit",
                json!({"token_limit": 100.5, "token_window_seconds": 60, "max_output_tokens": 10}),
            ),
            (
                "integer overflow",
                json!({"token_limit": 9223372036854775808_u64, "token_window_seconds": 60, "max_output_tokens": 10}),
            ),
        ] {
            let mut body = deployment("ollama", "qwen");
            body.as_object_mut()
                .unwrap()
                .extend(invalid_body.as_object().unwrap().clone());
            assert!(
                validate_body(CatalogKind::Deployment, &body).is_err(),
                "{label} must be rejected"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_edit_is_a_new_version_and_the_old_one_stays_readable() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let created = repo
            .create(
                org,
                CatalogKind::Provider,
                "ollama",
                &provider("http://ollama:11434/v1"),
                "alice",
            )
            .await?;
        assert_eq!(created.version, 1);
        let edited = repo
            .new_version(created.id, 1, &provider("http://other:11434/v1"), "bob")
            .await?;
        assert_eq!(edited.version, 2);
        assert_eq!(
            repo.get(created.id).await?.body["base_url"],
            "http://other:11434/v1"
        );
        // History is not rewritten: version 1 still says what it said, and who wrote it.
        let first = repo.get_version(created.id, 1).await?;
        assert_eq!(first.body["base_url"], "http://ollama:11434/v1");
        assert_eq!(first.changed_by, "alice");
        let history = repo.history(created.id).await?;
        assert_eq!(
            history.iter().map(|v| v.version).collect::<Vec<_>>(),
            vec![2, 1]
        );
        assert_eq!(history[0].changed_by, "bob");
        assert_eq!(
            history[0].created_by, "alice",
            "the entity's creator does not change"
        );
        Ok(())
    }

    /// The state the stand reached on 2026-11-10: `current_version` behind a version row that exists.
    async fn rewind_head(pool: &PgPool, id: Uuid, to: i32) {
        sqlx::query("UPDATE catalog_entity SET current_version = $2 WHERE id = $1")
            .bind(id)
            .bind(to)
            .execute(pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_edit_continues_from_the_newest_version_row_when_the_head_was_rewound() -> Result<()>
    {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let created = repo
            .create(
                org,
                CatalogKind::Provider,
                "ollama",
                &provider("http://a/v1"),
                "alice",
            )
            .await?;
        repo.new_version(created.id, 1, &provider("http://b/v1"), "alice")
            .await?;
        repo.new_version(created.id, 2, &provider("http://c/v1"), "alice")
            .await?;
        rewind_head(&pool, created.id, 1).await;
        // Version 2 and 3 rows exist above the head 1: the edit must not collide with them.
        let edited = repo
            .new_version(created.id, 1, &provider("http://d/v1"), "bob")
            .await?;
        assert_eq!(
            edited.version, 4,
            "the next number is above every existing row"
        );
        assert_eq!(repo.get(created.id).await?.body["base_url"], "http://d/v1");
        let history = repo.history(created.id).await?;
        assert_eq!(
            history.iter().map(|v| v.version).collect::<Vec<_>>(),
            vec![4, 3, 2, 1],
            "no row is overwritten"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_delete_continues_from_the_newest_version_row_when_the_head_was_rewound() -> Result<()>
    {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let created = repo
            .create(
                org,
                CatalogKind::Provider,
                "ollama",
                &provider("http://a/v1"),
                "alice",
            )
            .await?;
        repo.new_version(created.id, 1, &provider("http://b/v1"), "alice")
            .await?;
        rewind_head(&pool, created.id, 1).await;
        let deleted = repo.delete(created.id, 1, "bob").await?;
        assert_eq!(deleted.version, 3);
        assert_eq!(deleted.body["deleted"], true);
        Ok(())
    }

    #[tokio::test]
    async fn a_head_behind_its_newest_row_is_reported_and_a_consistent_one_is_not() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let fine = repo
            .create(
                org,
                CatalogKind::Provider,
                "fine",
                &provider("http://a/v1"),
                "alice",
            )
            .await?;
        let behind = repo
            .create(
                org,
                CatalogKind::Provider,
                "behind",
                &provider("http://b/v1"),
                "alice",
            )
            .await?;
        repo.new_version(behind.id, 1, &provider("http://c/v1"), "alice")
            .await?;
        rewind_head(&pool, behind.id, 1).await;
        let found = repo.versions_out_of_step().await?;
        assert_eq!(
            found,
            vec![(behind.id, "provider".to_owned(), "behind".to_owned(), 1, 2)]
        );
        assert!(found.iter().all(|entry| entry.0 != fine.id));
        Ok(())
    }

    #[tokio::test]
    async fn a_stale_edit_is_refused_instead_of_overwriting_a_concurrent_one() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let created = repo
            .create(
                org,
                CatalogKind::Provider,
                "ollama",
                &provider("http://a/v1"),
                "alice",
            )
            .await?;
        repo.new_version(created.id, 1, &provider("http://b/v1"), "alice")
            .await?;
        let stale = repo
            .new_version(created.id, 1, &provider("http://c/v1"), "bob")
            .await
            .unwrap_err();
        assert!(matches!(stale, Error::Conflict(_)), "{stale:?}");
        assert_eq!(repo.get(created.id).await?.body["base_url"], "http://b/v1");
        Ok(())
    }

    #[tokio::test]
    async fn deployment_slug_is_scoped_to_organization_and_identity_survives_edits() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let (one, two) = (org(&pool).await, org(&pool).await);
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        repo.create(
            one,
            CatalogKind::Provider,
            "provider-one",
            &provider("http://a/v1"),
            "alice",
        )
        .await?;
        repo.create(
            two,
            CatalogKind::Provider,
            "provider-two",
            &provider("http://b/v1"),
            "alice",
        )
        .await?;
        repo.create(
            one,
            CatalogKind::Provider,
            "shared-provider",
            &provider("http://a/v1"),
            "alice",
        )
        .await?;
        assert!(
            matches!(
                repo.create(
                    two,
                    CatalogKind::Provider,
                    "shared-provider",
                    &provider("http://b/v1"),
                    "alice"
                )
                .await,
                Err(Error::Conflict(_))
            ),
            "non-deployment catalog names remain platform-wide"
        );
        let first = repo
            .create(
                one,
                CatalogKind::Deployment,
                "shared",
                &deployment("provider-one", "m"),
                "alice",
            )
            .await?;
        // An organization still cannot create a second entity with the same slug.
        assert!(matches!(
            repo.create(
                one,
                CatalogKind::Deployment,
                "shared",
                &deployment("provider-one", "m"),
                "alice"
            )
            .await,
            Err(Error::Conflict(_))
        ));
        let second = repo
            .create(
                two,
                CatalogKind::Deployment,
                "shared",
                &deployment("provider-two", "m"),
                "alice",
            )
            .await?;
        assert_ne!(first.id, second.id);
        let edited = repo
            .new_version(first.id, 1, &deployment("provider-one", "m2"), "bob")
            .await?;
        assert_eq!(edited.id, first.id);
        assert_eq!(repo.get_version(first.id, 1).await?.body["model_id"], "m");
        Ok(())
    }

    #[tokio::test]
    async fn a_reference_to_something_that_does_not_exist_is_refused() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let (one, two) = (org(&pool).await, org(&pool).await);
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        assert!(
            matches!(
                repo.create(
                    one,
                    CatalogKind::Deployment,
                    "qwen",
                    &deployment("ollama", "m"),
                    "alice"
                )
                .await,
                Err(Error::InvalidInput(_))
            ),
            "no provider yet"
        );
        repo.create(
            two,
            CatalogKind::Provider,
            "ollama",
            &provider("http://a/v1"),
            "alice",
        )
        .await?;
        assert!(
            matches!(
                repo.create(
                    one,
                    CatalogKind::Deployment,
                    "qwen",
                    &deployment("ollama", "m"),
                    "alice"
                )
                .await,
                Err(Error::InvalidInput(_))
            ),
            "another organization's provider is not visible"
        );
        repo.create(
            one,
            CatalogKind::Provider,
            "ollama-one",
            &provider("http://a/v1"),
            "alice",
        )
        .await?;
        let deployment_entity = repo
            .create(
                one,
                CatalogKind::Deployment,
                "qwen",
                &deployment("ollama-one", "m"),
                "alice",
            )
            .await?;
        let runtime = json!({"profile_id": "explore-worker", "profile_version": 1, "role": "explore", "deployment": "qwen", "priority": 100, "max_concurrency": 1, "enabled": true});
        assert!(
            matches!(
                repo.create(one, CatalogKind::Runtime, "explore", &runtime, "alice")
                    .await,
                Err(Error::InvalidInput(_))
            ),
            "a runtime cannot reference a missing profile"
        );
        // An edit that points at a missing provider is refused too, and changes nothing.
        let broken = deployment("gone", "m");
        assert!(matches!(
            repo.new_version(deployment_entity.id, 1, &broken, "alice")
                .await,
            Err(Error::InvalidInput(_))
        ));
        assert_eq!(repo.get(deployment_entity.id).await?.version, 1);
        Ok(())
    }

    /// `skill-sets` REQ-SKS-002: a deployment uses a set of its own organization
    /// *or* its own notes and tools, never both.
    #[tokio::test]
    async fn a_deployment_uses_a_skill_set_of_its_organization_or_its_own_fields_never_both()
    -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let (one, two) = (org(&pool).await, org(&pool).await);
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        repo.create(
            one,
            CatalogKind::Provider,
            "ollama",
            &provider("http://a/v1"),
            "alice",
        )
        .await?;
        repo.create(
            one,
            CatalogKind::Skillset,
            "rules",
            &json!({"display_name": "Rules", "notes": "n"}),
            "alice",
        )
        .await?;
        repo.create(
            two,
            CatalogKind::Skillset,
            "theirs",
            &json!({"display_name": "Theirs"}),
            "bob",
        )
        .await?;
        let with = |skills: Value| json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": skills, "max_concurrency": 1, "enabled": true});
        let base = |extra: Value| {
            let mut skills = json!({"max_chars": 4000, "form": "json-call"});
            skills
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            skills
        };

        let created = repo
            .create(
                one,
                CatalogKind::Deployment,
                "by-set",
                &with(base(json!({"set": "rules"}))),
                "alice",
            )
            .await?;
        assert_eq!(created.body["skills"]["set"], "rules");
        // The old way still works, untouched: own notes and tools, no set.
        repo.create(
            one,
            CatalogKind::Deployment,
            "own",
            &with(base(
                json!({"notes": "mine", "tools": ["mcp__get_requirement"]}),
            )),
            "alice",
        )
        .await?;
        repo.create(
            one,
            CatalogKind::Deployment,
            "null-set",
            &with(base(json!({"set": null, "notes": "mine"}))),
            "alice",
        )
        .await?;
        for (label, skills) in [
            (
                "a set together with own notes",
                base(json!({"set": "rules", "notes": "mine"})),
            ),
            (
                "a set together with own tools",
                base(json!({"set": "rules", "tools": ["mcp__get_requirement"]})),
            ),
            ("a set that does not exist", base(json!({"set": "missing"}))),
            ("another organization's set", base(json!({"set": "theirs"}))),
            (
                "a set name that is not a slug",
                base(json!({"set": "Not A Slug"})),
            ),
            ("a set that is not text", base(json!({"set": 5}))),
        ] {
            assert!(
                matches!(
                    repo.create(one, CatalogKind::Deployment, "bad", &with(skills), "alice")
                        .await,
                    Err(Error::InvalidInput(_))
                ),
                "{label} must be refused"
            );
        }
        // An edit is held to the same rules and writes nothing when refused.
        assert!(matches!(
            repo.new_version(
                created.id,
                1,
                &with(base(json!({"set": "rules", "notes": "mine"}))),
                "alice"
            )
            .await,
            Err(Error::InvalidInput(_))
        ));
        assert!(
            matches!(
                repo.new_version(
                    created.id,
                    1,
                    &with(base(json!({"set": "missing"}))),
                    "alice"
                )
                .await,
                Err(Error::InvalidInput(_))
            ),
            "an edit that points at a set that does not exist is refused"
        );
        assert!(
            matches!(
                repo.new_version(
                    created.id,
                    1,
                    &with(base(json!({"set": "theirs"}))),
                    "alice"
                )
                .await,
                Err(Error::InvalidInput(_))
            ),
            "and so is one that points at another organization's set"
        );
        assert_eq!(repo.get(created.id).await?.version, 1);
        Ok(())
    }

    /// `skill-sets` REQ-SKS-001: a named set of notes and tools is a kind of catalog
    /// entity of its own, so it is versioned like the others. (This also proves the
    /// migration: the table refuses a kind its constraint does not list.)
    #[tokio::test]
    async fn a_skill_set_is_a_versioned_entity_and_its_body_is_held_to_a_shape() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let good = json!({"display_name": "Requirements first", "notes": "For requirements call the requirement search first.", "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]});
        let created = repo
            .create(
                org,
                CatalogKind::Skillset,
                "requirements-first",
                &good,
                "alice",
            )
            .await?;
        assert_eq!((created.kind, created.version), (CatalogKind::Skillset, 1));
        assert_eq!(CatalogKind::parse("skillset")?, CatalogKind::Skillset);
        let edited = repo
            .new_version(
                created.id,
                1,
                &json!({"display_name": "Requirements first", "notes": "Changed."}),
                "alice",
            )
            .await?;
        assert_eq!(edited.version, 2);
        assert_eq!(
            repo.get_version(created.id, 1).await?.body,
            good,
            "the old version stays readable"
        );
        assert!(
            repo.list(Some(org), Some(CatalogKind::Skillset))
                .await?
                .iter()
                .any(|e| e.slug == "requirements-first")
        );
        // Notes and tools are optional: a set may carry only one of them.
        repo.create(
            org,
            CatalogKind::Skillset,
            "tools-only",
            &json!({"display_name": "Tools only", "tools": ["mcp__get_requirement"]}),
            "alice",
        )
        .await?;
        for (label, body) in [
            (
                "an unknown field",
                json!({"display_name": "x", "form": "json-call"}),
            ),
            ("no name", json!({"notes": "n"})),
            ("an empty name", json!({"display_name": "  "})),
            (
                "notes that are not text",
                json!({"display_name": "x", "notes": 5}),
            ),
            (
                "notes longer than 1500 characters",
                json!({"display_name": "x", "notes": "x".repeat(1501)}),
            ),
            (
                "tools that are not a list of names",
                json!({"display_name": "x", "tools": "mcp__get_requirement"}),
            ),
            (
                "a tool name that is not text",
                json!({"display_name": "x", "tools": [5]}),
            ),
        ] {
            assert!(
                matches!(
                    repo.create(org, CatalogKind::Skillset, "bad", &body, "alice")
                        .await,
                    Err(Error::InvalidInput(_))
                ),
                "{label} must be refused"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_malformed_body_is_refused() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider("http://a/v1"),
            "alice",
        )
        .await?;
        for (label, body) in [
            (
                "a URL that is not http(s)",
                json!({"display_name": "x", "kind": "openai-compatible", "base_url": "ftp://x", "secret_ref": {"store": "k", "name": "n"}, "external": false, "enabled": true}),
            ),
            (
                "an unknown field",
                json!({"display_name": "x", "kind": "openai-compatible", "base_url": "http://x", "secret_ref": {"store": "k", "name": "n"}, "external": false, "enabled": true, "apikey": "sk-secret"}),
            ),
            (
                "an unknown kind",
                json!({"display_name": "x", "kind": "carrier-pigeon", "base_url": "http://x", "secret_ref": {"store": "k", "name": "n"}, "external": false, "enabled": true}),
            ),
        ] {
            assert!(
                matches!(
                    repo.create(org, CatalogKind::Provider, "bad", &body, "alice")
                        .await,
                    Err(Error::InvalidInput(_))
                ),
                "{label}"
            );
        }
        for (label, body) in [
            (
                "an unknown compatibility profile",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "magic", "max_concurrency": 1, "enabled": true}),
            ),
            (
                "zero concurrency",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "max_concurrency": 0, "enabled": true}),
            ),
            (
                "skills with no budget",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 0, "form": "json-call"}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "history with no budget",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "history": {"max_chars": 0}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "history with a field it does not have",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "history": {"max_chars": 10, "turns": 3}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "input_budget with no low mark",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "input_budget": {"high_chars": 100, "low_chars": 0}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "input_budget with the low mark not under the high one",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "input_budget": {"high_chars": 100, "low_chars": 100}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "input_budget with one mark",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "input_budget": {"high_chars": 100}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "input_budget with a field it does not have",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "input_budget": {"high_chars": 100, "low_chars": 50, "max_chars": 9}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "command_output with no limit",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "command_output": {"max_bytes": 0}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "command_output with no field",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "command_output": {}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "command_output with a field it does not have",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "command_output": {"max_bytes": 100, "max_chars": 9}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "masking with no window",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "masking": {"window_rounds": 0, "min_chars": 500}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "masking with no threshold",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "masking": {"window_rounds": 4}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "masking with a field it does not have",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "masking": {"window_rounds": 4, "min_chars": 500, "max_chars": 9}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "skills notes that are not text",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "notes": 5}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "skills notes longer than 1500 characters",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 9000, "form": "json-call", "notes": "x".repeat(1501)}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "skills notes longer than half the budget",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 1000, "form": "json-call", "notes": "x".repeat(501)}, "max_concurrency": 1, "enabled": true}),
            ),
            (
                "skills with an unknown form",
                json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 10, "form": "pretty"}, "max_concurrency": 1, "enabled": true}),
            ),
        ] {
            assert!(
                matches!(
                    repo.create(org, CatalogKind::Deployment, "bad", &body, "alice")
                        .await,
                    Err(Error::InvalidInput(_))
                ),
                "{label}"
            );
        }
        for slug in ["Bad", "-x", "a b", ""] {
            assert!(
                matches!(
                    repo.create(
                        org,
                        CatalogKind::Provider,
                        slug,
                        &provider("http://a/v1"),
                        "alice"
                    )
                    .await,
                    Err(Error::InvalidInput(_))
                ),
                "slug {slug:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_revision_moves_on_every_write_and_only_on_writes() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let start = repo.revision().await?;
        let created = repo
            .create(
                org,
                CatalogKind::Provider,
                "ollama",
                &provider("http://a/v1"),
                "alice",
            )
            .await?;
        assert_eq!(repo.revision().await?, start + 1);
        repo.list(Some(org), None).await?;
        assert_eq!(
            repo.revision().await?,
            start + 1,
            "a read must not move the revision"
        );
        repo.new_version(created.id, 1, &provider("http://b/v1"), "alice")
            .await?;
        assert_eq!(repo.revision().await?, start + 2);
        assert!(
            repo.create(
                org,
                CatalogKind::Provider,
                "ollama",
                &provider("http://a/v1"),
                "alice"
            )
            .await
            .is_err()
        );
        assert_eq!(
            repo.revision().await?,
            start + 2,
            "a refused write must not move the revision"
        );
        Ok(())
    }

    #[tokio::test]
    async fn listing_returns_the_current_version_of_each_entity_narrowed_by_org_and_kind()
    -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let (one, two) = (org(&pool).await, org(&pool).await);
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        let p = repo
            .create(
                one,
                CatalogKind::Provider,
                "ollama",
                &provider("http://a/v1"),
                "alice",
            )
            .await?;
        repo.new_version(p.id, 1, &provider("http://b/v1"), "alice")
            .await?;
        repo.create(
            one,
            CatalogKind::Deployment,
            "qwen",
            &deployment("ollama", "m"),
            "alice",
        )
        .await?;
        repo.create(
            two,
            CatalogKind::Provider,
            "other",
            &provider("http://c/v1"),
            "alice",
        )
        .await?;
        let providers = repo.list(Some(one), Some(CatalogKind::Provider)).await?;
        assert_eq!(providers.len(), 1);
        assert_eq!(
            (providers[0].version, providers[0].body["base_url"].as_str()),
            (2, Some("http://b/v1"))
        );
        assert_eq!(repo.list(Some(one), None).await?.len(), 2);
        assert_eq!(repo.list(Some(two), None).await?.len(), 1);
        Ok(())
    }

    /// REQ-ACI-018: a process definition is a versioned catalog entity like a
    /// skill set (this also proves the migration: the table refuses a kind
    /// its constraint does not list), and a profile's `process_ref` to a
    /// nonexistent one is rejected the same way an unknown `skills.set` is.
    #[tokio::test]
    async fn a_process_definition_is_a_versioned_entity_a_profile_may_reference() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        repo.create(
            org,
            CatalogKind::Skillset,
            "plan-v1",
            &json!({"display_name": "Plan v1"}),
            "alice",
        )
        .await?;
        let good = json!({"display_name": "Default coding cycle", "stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "plan", "kind": "model", "skills": ["plan-v1"]},
        ]});
        let created = repo
            .create(
                org,
                CatalogKind::Process,
                "weak-model-cycle",
                &good,
                "alice",
            )
            .await?;

        // REQ-ACI-019: a skill variant that names no real skill set is
        // rejected the same way a dangling `process_ref` is below.
        let dangling_skill = json!({"display_name": "x", "stages": [{"name": "plan", "kind": "model", "skills": ["no-such-skillset"]}]});
        let error = repo
            .create(
                org,
                CatalogKind::Process,
                "dangling-skill-cycle",
                &dangling_skill,
                "alice",
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)));
        assert_eq!((created.kind, created.version), (CatalogKind::Process, 1));
        assert_eq!(CatalogKind::parse("process")?, CatalogKind::Process);
        let edited = repo.new_version(created.id, 1, &json!({"display_name": "Default coding cycle", "stages": [{"name": "locate", "kind": "platform"}]}), "alice").await?;
        assert_eq!(edited.version, 2);
        assert!(
            repo.list(Some(org), Some(CatalogKind::Process))
                .await?
                .iter()
                .any(|e| e.slug == "weak-model-cycle")
        );

        // A profile names an image of the catalog (D17), which names a registry of the organization.
        repo.create(org, CatalogKind::Registry, "corp-harbor", &json!({"display_name": "Corp Harbor", "url": "https://harbor.corp", "discovery": {}, "enabled": true}), "alice").await?;
        repo.create(org, CatalogKind::Image, "worker-image", &json!({"display_name": "Worker", "registry": "corp-harbor", "reference": format!("harbor.corp/agents/worker@sha256:{}", "0".repeat(64)), "roles": ["coding"]}), "alice").await?;
        let mut profile_body = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        profile_body["process_ref"] = json!("weak-model-cycle");
        repo.create(org, CatalogKind::Profile, "worker", &profile_body, "alice")
            .await?;

        let mut dangling = profile_body;
        dangling["process_ref"] = json!("no-such-process");
        let error = repo
            .create(org, CatalogKind::Profile, "worker-2", &dangling, "alice")
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)));
        Ok(())
    }
}

#[cfg(test)]
mod role_tests {
    use super::*;
    use serde_json::json;

    fn runtime(role: &str) -> Value {
        json!({"profile_id": "worker", "profile_version": 1, "role": role, "deployment": "qwen", "priority": 10, "max_concurrency": 1, "allowed_networks": [], "enabled": true})
    }

    /// `agent-authored-proposal`: the catalog can say which deployment writes proposals.
    /// REQ-PLW-021: the response limit is an input of the configuration hash, so an admission is not carried over to a changed
    /// limit; a deployment that sets no limit keeps the hash it always had; the token limit and its window are not inputs.
    #[test]
    fn the_response_limit_changes_the_configuration_hash_and_a_deployment_without_one_keeps_its_hash()
     {
        let provider =
            json!({"base_url": "http://p/v1", "secret_ref": {"store": "kubernetes", "name": "k"}});
        let deployment = |extra: Value| {
            let mut body =
                json!({"model_id": "m", "compatibility_profile": "openai-chat-completions-v1"});
            for (key, value) in extra.as_object().unwrap() {
                body[key] = value.clone();
            }
            body
        };
        let without = verification_hash(&deployment(json!({})), &provider);
        assert_eq!(
            without, "e589ef6e8abf837a7a59b433714535e3807821811c8191ec2a8cd968726ebec5",
            "no limit: the hash computed before the limit was an input"
        );
        assert_eq!(
            without,
            verification_hash(&deployment(json!({"max_output_tokens": null})), &provider),
            "an unset limit is no limit"
        );
        assert_eq!(
            without,
            verification_hash(
                &deployment(
                    json!({"provider_circuit_breaker": {"failure_threshold": 3, "cooldown_seconds": 300}})
                ),
                &provider
            ),
            "the breaker is resilience policy, not a model capability: it does not revoke a check"
        );
        let limited = verification_hash(&deployment(json!({"max_output_tokens": 300})), &provider);
        assert_ne!(without, limited);
        assert_ne!(
            limited,
            verification_hash(&deployment(json!({"max_output_tokens": 301})), &provider)
        );
        assert_eq!(
            limited,
            verification_hash(
                &deployment(
                    json!({"max_output_tokens": 300, "token_limit": 5000, "token_window_seconds": 60})
                ),
                &provider
            ),
            "the budget does not change what the model is asked"
        );
        assert_eq!(
            without,
            verification_hash(
                &deployment(json!({"prompt_cache": {"mode": "unknown"}})),
                &provider
            ),
            "unknown cache capability is the legacy default"
        );
        assert_ne!(
            without,
            verification_hash(
                &deployment(json!({"prompt_cache": {"mode": "automatic"}})),
                &provider
            ),
            "a declared cache mode is part of the verified deployment configuration"
        );
        assert_ne!(
            without,
            verification_hash(
                &deployment(json!({"prompt_cache": {"mode": "explicit"}})),
                &provider
            ),
            "explicit cache behavior needs a distinct verification identity"
        );
    }

    /// The hash takes the secret by store and name: a new version of the same secret (a rotation, the recovery of a lost key) keeps the
    /// admissions of every deployment of the provider; another secret does not.
    #[test]
    fn a_new_version_of_the_same_secret_keeps_the_configuration_hash_and_another_secret_does_not() {
        let deployment =
            json!({"model_id": "m", "compatibility_profile": "openai-chat-completions-v1"});
        let provider = |name: &str, version: Option<u32>| {
            let mut secret = json!({"store": "platform", "name": name});
            if let Some(version) = version {
                secret["version"] = json!(version);
            }
            json!({"base_url": "http://p/v1", "secret_ref": secret})
        };
        let v3 = verification_hash(&deployment, &provider("key", Some(3)));
        assert_eq!(
            v3,
            verification_hash(&deployment, &provider("key", Some(4))),
            "the same secret under a new version is the same credential"
        );
        assert_eq!(
            v3,
            verification_hash(&deployment, &provider("key", None)),
            "a reference without a version hashes alike"
        );
        assert_ne!(
            v3,
            verification_hash(&deployment, &provider("other-key", Some(3))),
            "another secret is another credential"
        );
        assert_ne!(
            v3,
            verification_hash(
                &deployment,
                &json!({"base_url": "http://elsewhere/v1", "secret_ref": {"store": "platform", "name": "key", "version": 3}})
            ),
            "another endpoint is another configuration"
        );
    }

    #[test]
    fn a_runtime_may_take_the_propose_role_and_no_role_that_does_not_exist() {
        for role in ["explore", "coding", "propose", "reviewer", "supervisor"] {
            assert!(
                validate_body(CatalogKind::Runtime, &runtime(role)).is_ok(),
                "{role}"
            );
        }
        let error = validate_body(CatalogKind::Runtime, &runtime("unknown"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("unsupported runtime role"),
            "the message names invalid roles: {error}"
        );
    }

    /// The profile is the versioned owner of iteration limits; invalid bounds
    /// are rejected by the same pure validator used by catalog writes.
    #[test]
    fn profile_iteration_limits_are_validated() {
        let valid = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_attempts":3,"escalation_depth":1,"advisor_consultations_per_attempt":1,"max_model_rounds":32,"max_tool_calls":256});
        assert!(validate_body(CatalogKind::Profile, &valid).is_ok());

        for (field, good, bad) in [
            ("max_model_rounds", 128, 129),
            ("max_tool_calls", 4096, 4097),
        ] {
            let mut bounded = valid.clone();
            bounded[field] = json!(good);
            assert!(
                validate_body(CatalogKind::Profile, &bounded).is_ok(),
                "{field}={good}"
            );
            bounded[field] = json!(bad);
            assert!(
                matches!(
                    validate_body(CatalogKind::Profile, &bounded),
                    Err(Error::InvalidInput(_))
                ),
                "{field}={bad}"
            );
        }

        // managed-agent-operability 6.11 (REQ-MAR-014): an absent budget is refused naming the field, never
        // silently defaulted -- the live incident's profile v70 burned a whole Run on exactly that silent default.
        for field in ["max_model_rounds", "max_tool_calls"] {
            let mut without = valid.clone();
            without.as_object_mut().unwrap().remove(field);
            let refused = validate_body(CatalogKind::Profile, &without).unwrap_err();
            assert!(
                refused.to_string().contains(field),
                "the refusal names {field}: {refused}"
            );
        }

        let mut no_attempts = valid.clone();
        no_attempts["max_attempts"] = json!(0);
        assert!(matches!(
            validate_body(CatalogKind::Profile, &no_attempts),
            Err(Error::InvalidInput(_))
        ));

        let mut too_deep = valid;
        too_deep["escalation_depth"] = json!(2);
        assert!(matches!(
            validate_body(CatalogKind::Profile, &too_deep),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn review_profile_accepts_independent_instructions_and_versioned_skillsets() {
        let mut profile = json!({"display_name":"Security reviewer","purpose":"Review security boundaries","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_attempts":3,"escalation_depth":1,"advisor_consultations_per_attempt":1,"max_model_rounds":32,"max_tool_calls":256,"instructions":"Check authorization boundaries.","review_skillsets":[{"skillset":"security-review","version":3}]});
        assert!(validate_body(CatalogKind::Profile, &profile).is_ok());

        profile["review_skillsets"] = json!([
            {"skillset":"security-review","version":3},
            {"skillset":"security-review","version":3}
        ]);
        assert!(validate_body(CatalogKind::Profile, &profile).is_err(), "duplicate pins must not duplicate model context");
        profile["review_skillsets"] = json!([{"skillset":"security-review","version":0}]);
        assert!(validate_body(CatalogKind::Profile, &profile).is_err(), "a skillset version must be positive");
    }

    #[test]
    fn optional_provider_attempt_limit_is_bounded_and_legacy_profiles_remain_valid() {
        let mut profile = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        assert!(validate_body(CatalogKind::Profile, &profile).is_ok());
        profile["max_provider_attempts"] = Value::Null;
        assert!(validate_body(CatalogKind::Profile, &profile).is_ok());
        for limit in [1, 5, 100] {
            profile["max_provider_attempts"] = json!(limit);
            assert!(
                validate_body(CatalogKind::Profile, &profile).is_ok(),
                "limit {limit}"
            );
        }
        for limit in [0, 101] {
            profile["max_provider_attempts"] = json!(limit);
            assert!(
                matches!(
                    validate_body(CatalogKind::Profile, &profile),
                    Err(Error::InvalidInput(_))
                ),
                "limit {limit}"
            );
        }
    }

    /// REQ-ACI-018: the stage list is structurally validated the same way a
    /// skill set's shape is (this crate), while whether a named skill/tool/
    /// platform-primitive actually exists is checked by the server
    /// (REQ-ACI-019, `agent_catalog.rs`), not here.
    #[test]
    fn process_definition_stages_are_validated() {
        let good = json!({"display_name": "Default coding cycle", "stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "plan", "kind": "model", "skills": ["plan-v1"]},
            {"name": "edit", "kind": "model", "skills": ["edit-v1"], "tools": ["workspace__edit_file"]},
            {"name": "verify", "kind": "platform"},
            {"name": "classify", "kind": "platform"},
        ]});
        assert!(validate_body(CatalogKind::Process, &good).is_ok());

        for (label, body) in [
            ("no stages", json!({"stages": []})),
            (
                "a repeated stage name",
                json!({"stages": [{"name": "locate", "kind": "platform"}, {"name": "locate", "kind": "platform"}]}),
            ),
            (
                "an unknown stage kind",
                json!({"stages": [{"name": "locate", "kind": "carrier-pigeon"}]}),
            ),
            (
                "a model stage without a skill",
                json!({"stages": [{"name": "plan", "kind": "model", "skills": []}]}),
            ),
            (
                "a platform stage naming a skill",
                json!({"stages": [{"name": "locate", "kind": "platform", "skills": ["x"]}]}),
            ),
            (
                "an empty stage name",
                json!({"stages": [{"name": "  ", "kind": "platform"}]}),
            ),
        ] {
            assert!(
                matches!(
                    validate_body(CatalogKind::Process, &body),
                    Err(Error::InvalidInput(_))
                ),
                "{label} must be refused"
            );
        }
    }

    /// REQ-ACI-003: a stage maps a failure class to one of its own skill variants; a class that is not a
    /// failure class, a variant the stage does not list, and variants on a platform stage are refused.
    #[test]
    fn stage_variants_name_real_classes_and_the_stages_own_skills() {
        let body = |stage: serde_json::Value| json!({"display_name": "p", "stages": [stage]});
        let model = |variants: serde_json::Value| json!({"name": "edit", "kind": "model", "skills": ["edit-plain", "edit-compiler"], "variants": variants});
        assert!(
            validate_body(
                CatalogKind::Process,
                &body(model(json!({"compile_error": "edit-compiler"})))
            )
            .is_ok()
        );
        for (label, stage) in [
            (
                "an unknown class",
                model(json!({"compile_failure": "edit-compiler"})),
            ),
            (
                "a variant the stage does not list",
                model(json!({"compile_error": "edit-elsewhere"})),
            ),
            (
                "variants on a platform stage",
                json!({"name": "locate", "kind": "platform", "variants": {"compile_error": "edit-compiler"}}),
            ),
        ] {
            assert!(
                matches!(
                    validate_body(CatalogKind::Process, &body(stage)),
                    Err(Error::InvalidInput(_))
                ),
                "{label} must be refused"
            );
        }
    }

    /// REQ-ACI-011: the pause before a provider retry is bounded -- the platform caps it at an hour, so a profile
    /// that asks for more is refused when it is saved, not silently cut at dispatch.
    #[test]
    fn a_profile_cannot_ask_for_a_provider_pause_longer_than_the_platform_allows() {
        let base = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        assert!(
            validate_body(CatalogKind::Profile, &base).is_ok(),
            "the setting is optional"
        );
        let mut at_cap = base.clone();
        at_cap["provider_retry_delay_seconds"] = json!(3600);
        assert!(validate_body(CatalogKind::Profile, &at_cap).is_ok());
        let mut over = base.clone();
        over["provider_retry_delay_seconds"] = json!(3601);
        assert!(validate_body(CatalogKind::Profile, &over).is_err());
        // REQ-ACI-025: the model limit wait is capped at 7 days; zero is a legitimate choice (no wait).
        let mut wait_at_cap = base.clone();
        wait_at_cap["max_model_limit_wait_seconds"] = json!(604_800);
        assert!(validate_body(CatalogKind::Profile, &wait_at_cap).is_ok());
        let mut wait_zero = base.clone();
        wait_zero["max_model_limit_wait_seconds"] = json!(0);
        assert!(validate_body(CatalogKind::Profile, &wait_zero).is_ok());
        let mut wait_over = base.clone();
        wait_over["max_model_limit_wait_seconds"] = json!(604_801);
        assert!(validate_body(CatalogKind::Profile, &wait_over).is_err());
    }

    /// REQ-ACI-018: `process_ref` is validated as a slug the same way
    /// `skills.set` already is, not as free text.
    #[test]
    fn profile_process_ref_is_validated_as_a_slug() {
        let base = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        assert!(
            validate_body(CatalogKind::Profile, &base).is_ok(),
            "process_ref is optional"
        );

        let mut with_ref = base.clone();
        with_ref["process_ref"] = json!("weak-model-cycle");
        assert!(validate_body(CatalogKind::Profile, &with_ref).is_ok());

        let mut bad_ref = base;
        bad_ref["process_ref"] = json!("Not A Slug");
        assert!(matches!(
            validate_body(CatalogKind::Profile, &bad_ref),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn profile_external_mcp_bindings_are_versioned_and_validated() {
        let base = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        let mut bound = base.clone();
        bound["external_mcp"] =
            json!([{"alias":"notes","connection":"team-notes","version":2,"tools":["read_note"]}]);
        let refs =
            validate_body(CatalogKind::Profile, &bound).expect("a valid versioned proxy binding");
        assert!(
            refs.iter()
                .any(|(kind, slug)| *kind == CatalogKind::McpConnection && slug == "team-notes")
        );
        for invalid in [
            json!([{"alias":"notes","connection":"team-notes","version":0,"tools":["read_note"]}]),
            json!([{"alias":"notes","connection":"team-notes","version":1,"tools":[]}]),
            json!([
                {"alias":"notes","connection":"team-notes","version":1,"tools":["read_note"]},
                {"alias":"notes","connection":"other","version":1,"tools":["write_note"]}
            ]),
        ] {
            let mut candidate = base.clone();
            candidate["external_mcp"] = invalid;
            assert!(matches!(
                validate_body(CatalogKind::Profile, &candidate),
                Err(Error::InvalidInput(_))
            ));
        }
    }
}

#[cfg(test)]
mod image_tests {
    use super::tests::{SERIAL, org, reset};
    use super::*;
    use serde_json::json;

    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn image(reference: &str) -> Value {
        json!({"display_name": "Rust 1.98", "registry": "corp-harbor", "reference": reference, "stack_tags": ["rust"], "tags": ["cargo-cache"], "roles": ["coding", "explore"]})
    }

    fn provider_body() -> Value {
        json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": "http://ollama:11434/v1", "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true})
    }

    fn registry(url: &str) -> Value {
        json!({"display_name": "Corp Harbor", "url": url, "secret_ref": {"store": "platform", "name": "harbor-pull", "version": 1}, "discovery": {"repositories": ["agents/*"], "tag_pattern": "^[0-9]+\\.", "use_catalog_api": true}, "enabled": true})
    }

    fn pinned() -> String {
        format!("harbor.corp/agents/rust@{DIGEST}")
    }

    #[tokio::test]
    async fn review_profile_keeps_instructions_and_the_exact_skillset_version() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(org, CatalogKind::Registry, "corp-harbor", &registry("https://harbor.corp"), "alice").await?;
        repo.create(org, CatalogKind::Image, "review-worker", &json!({"display_name":"Reviewer", "registry":"corp-harbor", "reference":pinned(), "roles":["reviewer"]}), "alice").await?;
        let skillset = repo.create(org, CatalogKind::Skillset, "security-review", &json!({"display_name":"Security review", "notes":"v1 boundary checks"}), "alice").await?;
        repo.new_version(skillset.id, 1, &json!({"display_name":"Security review", "notes":"v2 boundary checks"}), "alice").await?;
        let profile = json!({"display_name":"Security reviewer", "purpose":"Check authorization", "instructions":"Look for privilege escalation.", "review_skillsets":[{"skillset":"security-review","version":1}], "ready":false, "capabilities":[], "allowed_tools":[], "isolation":"standard", "image":"review-worker", "service_account":"worker", "cpu_limit":"1", "memory_limit":"1Gi", "deadline_seconds":60, "max_model_rounds":32, "max_tool_calls":256});
        let created = repo.create(org, CatalogKind::Profile, "security-reviewer", &profile, "alice").await?;
        assert_eq!(created.body["instructions"], "Look for privilege escalation.");
        assert_eq!(created.body["review_skillsets"][0]["version"], 1);
        let mut missing = profile;
        missing["review_skillsets"] = json!([{"skillset":"security-review","version":3}]);
        let error = repo.create(org, CatalogKind::Profile, "missing-skillset-version", &missing, "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("security-review@3"), "{error:?}");
        Ok(())
    }

    /// REQ-ARI-001: the reference must pin a digest, and "pin" is a format, not a substring.
    #[test]
    fn an_image_reference_must_carry_a_well_formed_digest() {
        assert!(validate_body(CatalogKind::Image, &image(&pinned())).is_ok());
        assert!(
            validate_body(
                CatalogKind::Image,
                &image(&format!("harbor.corp:5000/agents/rust:1.98@{DIGEST}"))
            )
            .is_ok(),
            "a host:port and a source tag are fine"
        );
        for (label, reference) in [
            (
                "a tag only",
                "registry.example/agents/rust:latest".to_owned(),
            ),
            (
                "a tag that mentions sha256",
                "registry.example/agents/rust:sha256".to_owned(),
            ),
            (
                "sha256 without the @",
                format!("registry.example/agents/rust{DIGEST}"),
            ),
            (
                "a truncated digest",
                "registry.example/agents/rust@sha256:abc".to_owned(),
            ),
            (
                "an upper-case digest",
                format!(
                    "registry.example/agents/rust@sha256:{}",
                    "ABCDEF0123456789".repeat(4)
                ),
            ),
            (
                "a non-hex digest",
                format!("registry.example/agents/rust@sha256:{}", "g".repeat(64)),
            ),
            (
                "a digest with trailing text",
                format!("registry.example/agents/rust@{DIGEST} --privileged"),
            ),
            ("no repository", format!("@{DIGEST}")),
            ("no registry host", format!("rust@{DIGEST}")),
        ] {
            let error = validate_body(CatalogKind::Image, &image(&reference)).expect_err(label);
            assert!(
                matches!(error, Error::InvalidInput(_)),
                "{label}: {error:?}"
            );
        }
        let message = validate_body(
            CatalogKind::Image,
            &image("registry.example/agents/rust:latest"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            message.contains("digest"),
            "the refusal explains that a digest is needed: {message}"
        );
    }

    /// REQ-ARI-001 / D1: tags, roles and the shape of the body.
    #[test]
    fn an_image_body_is_held_to_its_shape() {
        let with = |field: &str, value: Value| {
            let mut body = image(&pinned());
            body[field] = value;
            body
        };
        for (label, body) in [
            ("an upper-case tag", with("tags", json!(["GPU"]))),
            ("a tag starting with a dash", with("tags", json!(["-gpu"]))),
            ("a tag with a space", with("tags", json!(["has gpu"]))),
            ("a repeated tag", with("tags", json!(["gpu", "gpu"]))),
            (
                "a repeated stack tag",
                with("stack_tags", json!(["rust", "rust"])),
            ),
            (
                "a role that does not exist",
                with("roles", json!(["coding", "unknown"])),
            ),
            ("no roles", with("roles", json!([]))),
            ("an empty name", with("display_name", json!("  "))),
            ("an unknown field", with("image_digest", json!("x"))),
            (
                "a registry that is not a slug",
                with("registry", json!("Corp Harbor")),
            ),
            ("no registry", {
                let mut body = image(&pinned());
                body.as_object_mut().unwrap().remove("registry");
                body
            }),
        ] {
            assert!(
                matches!(
                    validate_body(CatalogKind::Image, &body),
                    Err(Error::InvalidInput(_))
                ),
                "{label} must be refused"
            );
        }
        // The same tag may be a stack tag and a free tag at once (decided 2026-10-08): the two lists are separate.
        assert!(validate_body(CatalogKind::Image, &with("tags", json!(["rust"]))).is_ok());
        let all_roles = with("roles", json!(["explore", "propose", "coding"]));
        assert!(validate_body(CatalogKind::Image, &all_roles).is_ok());
        assert_eq!(CatalogKind::parse("image").unwrap(), CatalogKind::Image);
    }

    /// REQ-ARI-001 / REQ-ARI-004: a stack tag comes from the organization's dictionary, the refusal names the tag, and the dictionary
    /// is the organization's own and an administrator edits it.
    #[tokio::test]
    async fn a_stack_tag_must_be_in_the_organizations_dictionary() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let (one, two) = (org(&pool).await, org(&pool).await);
        let repo = PostgresModelCatalogRepository::new(pool);

        let defaults = repo.stack_tags(one).await?;
        for tag in [
            "rust",
            "java",
            "kotlin",
            "node",
            "typescript",
            "react",
            "python",
            "go",
        ] {
            assert!(
                defaults.iter().any(|t| t == tag),
                "the default dictionary has {tag}: {defaults:?}"
            );
        }

        repo.create(
            one,
            CatalogKind::Registry,
            "corp-harbor",
            &registry("https://harbor.corp"),
            "alice",
        )
        .await?;
        // Catalog slugs of every kind but deployments are platform-wide, so the second organization's registry has a slug of its own.
        repo.create(
            two,
            CatalogKind::Registry,
            "harbor-two",
            &registry("https://harbor.corp"),
            "alice",
        )
        .await?;
        let created = repo
            .create(
                one,
                CatalogKind::Image,
                "rust-198",
                &image(&pinned()),
                "alice",
            )
            .await?;
        assert_eq!((created.kind, created.version), (CatalogKind::Image, 1));

        let mut typo = image(&pinned());
        typo["stack_tags"] = json!(["rustt"]);
        let error = repo
            .create(one, CatalogKind::Image, "rust-typo", &typo, "alice")
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(
            error.to_string().contains("rustt"),
            "the refusal names the tag: {error}"
        );
        let edit_error = repo
            .new_version(created.id, 1, &typo, "alice")
            .await
            .unwrap_err();
        assert!(
            edit_error.to_string().contains("rustt"),
            "an edit is held to the dictionary as well: {edit_error}"
        );

        // An administrator adds the tag; the same body is then accepted, in this organization only.
        let mut extended = defaults.clone();
        extended.push("rustt".to_owned());
        repo.set_stack_tags(one, &extended).await?;
        repo.create(one, CatalogKind::Image, "rust-typo", &typo, "alice")
            .await?;
        let mut typo_two = typo.clone();
        typo_two["registry"] = json!("harbor-two");
        let other = repo
            .create(two, CatalogKind::Image, "rust-typo-two", &typo_two, "alice")
            .await
            .unwrap_err();
        assert!(
            other.to_string().contains("rustt"),
            "another organization's dictionary is unchanged: {other}"
        );

        // A badly formed dictionary is refused and leaves the old one.
        for bad in [
            vec!["Rust".to_owned()],
            vec!["go".to_owned(), "go".to_owned()],
            vec![String::new()],
        ] {
            assert!(
                matches!(
                    repo.set_stack_tags(one, &bad).await,
                    Err(Error::InvalidInput(_))
                ),
                "{bad:?}"
            );
        }
        assert_eq!(repo.stack_tags(one).await?, {
            let mut e = extended;
            e.sort();
            e
        });
        Ok(())
    }

    /// REQ-ARI-006 / D3a-D3b: the address and the search filters of a registry are held to a shape.
    #[test]
    fn a_registry_body_is_held_to_its_shape() {
        assert!(validate_body(CatalogKind::Registry, &registry("https://harbor.corp")).is_ok());
        assert!(
            validate_body(CatalogKind::Registry, &registry("http://127.0.0.1:5000/")).is_ok(),
            "a port and a trailing slash are fine"
        );
        let minimal = json!({"display_name": "Open", "url": "https://ghcr.io", "enabled": true});
        assert!(
            validate_body(CatalogKind::Registry, &minimal).is_ok(),
            "credentials and filters are optional"
        );
        let with = |field: &str, value: Value| {
            let mut body = registry("https://harbor.corp");
            body[field] = value;
            body
        };
        let discovery = |value: Value| with("discovery", value);
        for (label, body) in [
            ("a url without a scheme", with("url", json!("harbor.corp"))),
            (
                "a url with a path",
                with("url", json!("https://harbor.corp/v2")),
            ),
            (
                "a url with credentials",
                with("url", json!("https://user:pw@harbor.corp")),
            ),
            ("an ftp url", with("url", json!("ftp://harbor.corp"))),
            (
                "a port that is not a number",
                with("url", json!("https://harbor.corp:abc")),
            ),
            ("an empty name", with("display_name", json!(" "))),
            (
                "a secret ref without a name",
                with("secret_ref", json!({"store": "platform", "name": ""})),
            ),
            (
                "a tag pattern that is not a regex",
                discovery(
                    json!({"tag_pattern": "([", "repositories": [], "use_catalog_api": true}),
                ),
            ),
            (
                "a repository pattern with spaces",
                discovery(json!({"repositories": ["agents /*"]})),
            ),
            (
                "a wildcard without the catalog api",
                discovery(json!({"repositories": ["agents/*"], "use_catalog_api": false})),
            ),
            ("an unknown field", with("password", json!("x"))),
        ] {
            assert!(
                matches!(
                    validate_body(CatalogKind::Registry, &body),
                    Err(Error::InvalidInput(_))
                ),
                "{label} must be refused"
            );
        }
        assert!(validate_body(CatalogKind::Registry, &discovery(json!({"repositories": ["agents/rust", "platform/worker"], "use_catalog_api": false}))).is_ok(), "exact names need no catalog api");
        assert!(
            registry_host("HTTPS://x").is_err(),
            "the scheme is lower case, as in a url a person types"
        );
        assert_eq!(
            registry_host("https://Harbor.Corp:5000/").unwrap(),
            "harbor.corp:5000"
        );
        assert_eq!(reference_host(&pinned()).as_deref(), Some("harbor.corp"));
    }

    /// REQ-ARI-002 / REQ-ARI-006: an image names a registry of its organization that is on and is its host; the registry under an
    /// image is not deleted, and switching a registry off takes no image away.
    #[tokio::test]
    async fn an_image_belongs_to_an_enabled_registry_of_its_host() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let (one, two) = (org(&pool).await, org(&pool).await);
        let repo = PostgresModelCatalogRepository::new(pool);
        let harbor = repo
            .create(
                one,
                CatalogKind::Registry,
                "corp-harbor",
                &registry("https://harbor.corp"),
                "alice",
            )
            .await?;
        repo.create(
            one,
            CatalogKind::Registry,
            "ghcr",
            &json!({"display_name": "GHCR", "url": "https://ghcr.io", "enabled": true}),
            "alice",
        )
        .await?;
        repo.create(
            two,
            CatalogKind::Registry,
            "other-org",
            &registry("https://harbor.corp"),
            "alice",
        )
        .await?;

        // No registry of that name, a registry of another organization, and a host that is not the registry's.
        let mut unknown = image(&pinned());
        unknown["registry"] = json!("no-such-registry");
        let error = repo
            .create(one, CatalogKind::Image, "i-unknown", &unknown, "alice")
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_))
                && error.to_string().contains("no-such-registry"),
            "{error:?}"
        );
        let mut foreign = image(&pinned());
        foreign["registry"] = json!("other-org");
        assert!(
            matches!(
                repo.create(one, CatalogKind::Image, "i-foreign", &foreign, "alice")
                    .await,
                Err(Error::InvalidInput(_))
            ),
            "another organization's registry is not ours"
        );
        let mut elsewhere = image(&format!("ghcr.io/agents/rust@{DIGEST}"));
        elsewhere["registry"] = json!("corp-harbor");
        let error = repo
            .create(one, CatalogKind::Image, "i-elsewhere", &elsewhere, "alice")
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(
            error.to_string().contains("ghcr.io") && error.to_string().contains("harbor.corp"),
            "the refusal names both hosts: {error}"
        );
        // The same reference is fine under the registry whose host it is.
        elsewhere["registry"] = json!("ghcr");
        repo.create(one, CatalogKind::Image, "i-ghcr", &elsewhere, "alice")
            .await?;

        let created = repo
            .create(
                one,
                CatalogKind::Image,
                "rust-198",
                &image(&pinned()),
                "alice",
            )
            .await?;
        let refused = repo.delete(harbor.id, 1, "alice").await.unwrap_err();
        assert!(
            matches!(refused, Error::Conflict(_)) && refused.to_string().contains("image rust-198"),
            "the registry under an image stays and the refusal names the image: {refused:?}"
        );

        // Switched off: the image stays, an edit that keeps the reference is fine, a new image is refused.
        let mut off = registry("https://harbor.corp");
        off["enabled"] = json!(false);
        repo.new_version(harbor.id, 1, &off, "alice").await?;
        let mut renamed = image(&pinned());
        renamed["display_name"] = json!("Rust 1.98 (renamed)");
        repo.new_version(created.id, 1, &renamed, "alice").await?;
        let error = repo
            .create(
                one,
                CatalogKind::Image,
                "rust-199",
                &image(&pinned()),
                "alice",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_)) && error.to_string().contains("disabled"),
            "{error:?}"
        );
        let mut moved = renamed.clone();
        moved["reference"] = json!(format!("harbor.corp/agents/other@{DIGEST}"));
        assert!(
            matches!(
                repo.new_version(created.id, 2, &moved, "alice").await,
                Err(Error::InvalidInput(_))
            ),
            "pointing the image at another reference counts as registering it anew"
        );
        assert!(
            repo.list(Some(one), Some(CatalogKind::Image))
                .await?
                .iter()
                .any(|e| e.slug == "rust-198"),
            "switching a registry off removes no image"
        );

        // Once no image refers to it, the registry goes.
        repo.delete(created.id, 2, "alice").await?;
        repo.delete(harbor.id, 2, "alice").await?;
        Ok(())
    }

    /// REQ-ARI-003 / D17: a profile names an image of the catalog; one without an image is refused, and so is one that still carries an
    /// `image_digest` string. And it runs only in roles its image
    /// serves: a runtime that gives it another role, and a profile that moves to an image lacking a role a runtime already gives it, are refused.
    #[tokio::test]
    async fn a_profile_runs_only_in_roles_its_image_serves() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Registry,
            "corp-harbor",
            &registry("https://harbor.corp"),
            "alice",
        )
        .await?;
        let mut explore_only = image(&pinned());
        explore_only["roles"] = json!(["explore"]);
        repo.create(
            org,
            CatalogKind::Image,
            "explore-img",
            &explore_only,
            "alice",
        )
        .await?;
        let mut coding_too = image(&pinned());
        coding_too["roles"] = json!(["coding", "explore"]);
        repo.create(org, CatalogKind::Image, "coding-img", &coding_too, "alice")
            .await?;
        repo.create(
            org,
            CatalogKind::Provider,
            "ollama",
            &provider_body(),
            "alice",
        )
        .await?;
        repo.create(org, CatalogKind::Deployment, "qwen", &json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false}), "alice").await?;
        let profile = |image: Option<&str>, digest: Option<&str>| {
            let mut body = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
            if let Some(image) = image {
                body["image"] = json!(image);
            }
            if let Some(digest) = digest {
                body["image_digest"] = json!(digest);
            }
            body
        };
        let runtime = |profile: &str, role: &str| json!({"profile_id": profile, "profile_version": 1, "role": role, "deployment": "qwen", "priority": 1, "max_concurrency": 1, "enabled": true});

        // A profile with neither an image nor a digest is refused and says to choose an image; the old way, a digest string, is refused too.
        let error = repo
            .create(
                org,
                CatalogKind::Profile,
                "nothing",
                &profile(None, None),
                "alice",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_)) && error.to_string().contains("image"),
            "{error:?}"
        );
        let error = repo
            .create(
                org,
                CatalogKind::Profile,
                "legacy",
                &profile(None, Some("old@sha256:abc")),
                "alice",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_)) && error.to_string().contains("choose one"),
            "an image_digest alone does not make a profile: {error:?}"
        );
        let error = repo
            .create(
                org,
                CatalogKind::Profile,
                "both",
                &profile(Some("coding-img"), Some("old@sha256:abc")),
                "alice",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_)) && error.to_string().contains("image_digest"),
            "a digest beside an image is not carried along: {error:?}"
        );

        // A runtime gives the profile a role its image does not serve.
        let worker = repo
            .create(
                org,
                CatalogKind::Profile,
                "worker",
                &profile(Some("explore-img"), None),
                "alice",
            )
            .await?;
        let error = repo
            .create(
                org,
                CatalogKind::Runtime,
                "worker-coding",
                &runtime("worker", "coding"),
                "alice",
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(
            error.to_string().contains("explore-img") && error.to_string().contains("coding"),
            "the refusal names the image and the role: {error}"
        );
        repo.create(
            org,
            CatalogKind::Runtime,
            "worker-explore",
            &runtime("worker", "explore"),
            "alice",
        )
        .await?;

        // A profile moves to an image that does not serve a role a runtime already gives it.
        let mut moved = profile(Some("coding-img"), None);
        moved["ready"] = json!(false);
        let moved_version = repo.new_version(worker.id, 1, &moved, "alice").await?;
        assert_eq!(
            moved_version.version, 2,
            "coding-img serves explore as well, so the move is fine"
        );
        let moved_back = repo
            .new_version(worker.id, 2, &profile(Some("explore-img"), None), "alice")
            .await;
        assert!(
            moved_back.is_ok(),
            "explore-img serves the runtime's explore role: {moved_back:?}"
        );
        repo.create(
            org,
            CatalogKind::Runtime,
            "worker-coding-2",
            &runtime("worker", "coding"),
            "alice",
        )
        .await
        .unwrap_err();
        let error = repo
            .new_version(worker.id, 3, &profile(Some("coding-img"), None), "alice")
            .await;
        assert!(error.is_ok(), "coding-img serves both: {error:?}");
        repo.create(
            org,
            CatalogKind::Runtime,
            "worker-coding-ok",
            &runtime("worker", "coding"),
            "alice",
        )
        .await?;
        let error = repo
            .new_version(worker.id, 4, &profile(Some("explore-img"), None), "alice")
            .await
            .unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(
            error.to_string().contains("worker-coding-ok")
                && error.to_string().contains("explore-img"),
            "the refusal names the runtime and the image: {error}"
        );
        let identity_id = Uuid::new_v4();
        let mut registered = profile(Some("coding-img"), None);
        registered["agent_identity_id"] = json!(identity_id);
        let registered = repo
            .create(
                org,
                CatalogKind::Profile,
                "registered-agent",
                &registered,
                "alice",
            )
            .await?;
        let mut same_identity = profile(Some("coding-img"), None);
        same_identity["agent_identity_id"] = json!(identity_id);
        assert!(
            repo.new_version(registered.id, 1, &same_identity, "alice")
                .await
                .is_ok()
        );
        let mut changed_identity = profile(Some("coding-img"), None);
        changed_identity["agent_identity_id"] = json!(Uuid::new_v4());
        let error = repo
            .new_version(registered.id, 2, &changed_identity, "alice")
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_)) && error.to_string().contains("immutable"),
            "a profile cannot silently become another agent: {error}"
        );
        Ok(())
    }

    /// registry-bearer-auth 1.1 (REQ-ARI-009): a registry that hands out tokens says how to get one -- a type, the address, the field of the
    /// answer -- and the settings are checked where they are saved: all or none, a known type, an address with no credentials in it that is no
    /// less protected than the registry, a secret for `basic`. The settings of a registry survive a save as typed; one without them is as before.
    #[tokio::test]
    async fn a_registry_that_hands_out_tokens_names_how_to_get_one_and_the_settings_are_checked()
    -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        let harbor = |extra: Value| {
            let mut body = registry("https://harbor.corp");
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            body
        };
        let url = "https://harbor.corp/service/token?service=harbor-registry&client-id=platform&offline_token=true";

        let made = repo
            .create(
                org,
                CatalogKind::Registry,
                "harbor",
                &harbor(
                    json!({"login_type": "Basic", "login_url": url, "token_field": "access_token"}),
                ),
                "alice",
            )
            .await?;
        assert_eq!(
            (
                made.body["login_type"].clone(),
                made.body["login_url"].clone(),
                made.body["token_field"].clone()
            ),
            (json!("Basic"), json!(url), json!("access_token"))
        );
        assert_eq!(repo.get(made.id).await?.body, made.body, "kept as typed");
        // Anonymous needs no secret, and no field means `token`; a registry with none of it is as before.
        let mut public = registry("https://registry.example");
        public.as_object_mut().unwrap().remove("secret_ref");
        public.as_object_mut().unwrap().extend(json!({"login_type": "anonymous", "login_url": "https://auth.example/token?service=registry.example"}).as_object().unwrap().clone());
        assert!(validate_body(CatalogKind::Registry, &public).is_ok());
        let oauth =
            harbor(json!({"login_type": "OAuth2", "login_url": "https://auth.corp/oauth/token"}));
        assert!(
            validate_body(CatalogKind::Registry, &oauth).is_ok(),
            "oauth2 with a secret, in any case, is valid"
        );
        assert!(
            validate_body(CatalogKind::Registry, &registry("https://harbor.corp")).is_ok(),
            "a registry without token settings is valid as it was"
        );
        // A local registry on http may name an http token address; an https registry may not.
        let mut local = registry("http://localhost:5001");
        local.as_object_mut().unwrap().extend(
            json!({"login_type": "basic", "login_url": "http://localhost:5001/token"})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(validate_body(CatalogKind::Registry, &local).is_ok());

        for (label, extra, needle) in [
            (
                "a type without an address",
                json!({"login_type": "basic"}),
                "login_url",
            ),
            (
                "an address without a type",
                json!({"login_url": url}),
                "login_type",
            ),
            (
                "a field name without a type",
                json!({"token_field": "token"}),
                "login_type",
            ),
            (
                "an unknown type",
                json!({"login_type": "kerberos", "login_url": url}),
                "oauth2 or anonymous",
            ),
            (
                "oauth2 with no secret on the registry",
                json!({"login_type": "oauth2", "login_url": url, "secret_ref": null}),
                "secret",
            ),
            (
                "a password in the address of an oauth2 login",
                json!({"login_type": "oauth2", "login_url": "https://puller:secret-pw@harbor.corp/token"}),
                "user name or password",
            ),
            (
                "basic with no secret on the registry",
                json!({"login_type": "basic", "login_url": url, "secret_ref": null}),
                "secret",
            ),
            (
                "a password in the address",
                json!({"login_type": "basic", "login_url": "https://puller:secret-pw@harbor.corp/service/token"}),
                "user name or password",
            ),
            (
                "a user name in the address",
                json!({"login_type": "basic", "login_url": "https://puller@harbor.corp/service/token"}),
                "user name or password",
            ),
            (
                "not an http address",
                json!({"login_type": "basic", "login_url": "ftp://harbor.corp/token"}),
                "http(s)",
            ),
            (
                "no scheme",
                json!({"login_type": "basic", "login_url": "harbor.corp/token"}),
                "http(s)",
            ),
            (
                "no host",
                json!({"login_type": "basic", "login_url": "https:///token"}),
                "host",
            ),
            (
                "a fragment",
                json!({"login_type": "basic", "login_url": "https://harbor.corp/token#x"}),
                "fragment",
            ),
            (
                "http token address for an https registry",
                json!({"login_type": "basic", "login_url": "http://harbor.corp/token"}),
                "less protected",
            ),
            (
                "an empty field name",
                json!({"login_type": "basic", "login_url": url, "token_field": ""}),
                "token_field",
            ),
            (
                "a field name with a space",
                json!({"login_type": "basic", "login_url": url, "token_field": "access token"}),
                "token_field",
            ),
        ] {
            let mut body = harbor(json!({}));
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            if body["secret_ref"].is_null() {
                body.as_object_mut().unwrap().remove("secret_ref");
            }
            let error = validate_body(CatalogKind::Registry, &body)
                .expect_err(label)
                .to_string();
            assert!(
                error.contains(needle),
                "{label}: the refusal says {needle:?}: {error}"
            );
        }
        Ok(())
    }

    /// D17: a profile saved before images existed (an `image_digest` string and no `image`) stays in the catalog as data, but it cannot be
    /// saved again as it is -- not edited, not switched to ready -- and it is saved once an image of the catalog is chosen for it.
    #[tokio::test]
    async fn a_profile_saved_before_images_cannot_be_saved_again_without_an_image() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool.clone());
        repo.create(
            org,
            CatalogKind::Registry,
            "corp-harbor",
            &registry("https://harbor.corp"),
            "alice",
        )
        .await?;
        repo.create(
            org,
            CatalogKind::Image,
            "coding-img",
            &image(&pinned()),
            "alice",
        )
        .await?;
        let modern = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"coding-img","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        let stored = repo
            .create(org, CatalogKind::Profile, "worker", &modern, "alice")
            .await?;
        // The row as it was written by the platform of before: the image string, no image.
        let legacy = json!({"display_name":"Worker","purpose":"Coding","ready":true,"capabilities":[],"isolation":"standard","image_digest":"old@sha256:abc","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        sqlx::query(
            "UPDATE catalog_entity_version SET body = $2 WHERE entity_id = $1 AND version = 1",
        )
        .bind(stored.id)
        .bind(&legacy)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            repo.get(stored.id).await?.body,
            legacy,
            "the old row is read as it is"
        );

        // Switching it on, or editing anything else, is not enough: it needs an image.
        let mut toggled = legacy.clone();
        toggled["ready"] = json!(false);
        let error = repo
            .new_version(stored.id, 1, &toggled, "alice")
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(_)) && error.to_string().contains("choose one"),
            "{error:?}"
        );
        // With an image chosen and the old string dropped it is saved.
        let mut chosen = legacy.clone();
        chosen.as_object_mut().unwrap().remove("image_digest");
        chosen["image"] = json!("coding-img");
        let saved = repo.new_version(stored.id, 1, &chosen, "alice").await?;
        assert_eq!(
            (saved.version, saved.body["image"].clone()),
            (2, json!("coding-img"))
        );
        // The string kept beside the image is refused: the reference comes from the image.
        let mut kept = chosen.clone();
        kept["image_digest"] = json!("old@sha256:abc");
        assert!(matches!(
            repo.new_version(stored.id, 2, &kept, "alice").await,
            Err(Error::InvalidInput(_))
        ));
        Ok(())
    }

    /// REQ-ARI-001 / REQ-MCC-003: an image a profile points at is not deleted, and the refusal names the profile; once the profile
    /// is gone the image goes, softly, and its history stays.
    #[tokio::test]
    async fn an_image_under_a_profile_is_not_deleted() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        repo.create(
            org,
            CatalogKind::Registry,
            "corp-harbor",
            &registry("https://harbor.corp"),
            "alice",
        )
        .await?;
        let created = repo
            .create(
                org,
                CatalogKind::Image,
                "rust-198",
                &image(&pinned()),
                "alice",
            )
            .await?;

        let profile = |image: &str| json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image": image,"service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_model_rounds":32,"max_tool_calls":256});
        let dangling = repo
            .create(
                org,
                CatalogKind::Profile,
                "worker",
                &profile("no-such-image"),
                "alice",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(dangling, Error::InvalidInput(_)),
            "a profile cannot point at an image that does not exist: {dangling:?}"
        );
        let worker = repo
            .create(
                org,
                CatalogKind::Profile,
                "worker",
                &profile("rust-198"),
                "alice",
            )
            .await?;

        let refused = repo.delete(created.id, 1, "alice").await.unwrap_err();
        assert!(matches!(refused, Error::Conflict(_)), "{refused:?}");
        assert!(
            refused.to_string().contains("profile worker"),
            "the refusal names the profile: {refused}"
        );
        assert!(
            !is_deleted(&repo.get(created.id).await?.body),
            "a refused deletion changes nothing"
        );

        repo.delete(worker.id, 1, "alice").await?;
        let deleted = repo.delete(created.id, 1, "alice").await?;
        assert!(is_deleted(&deleted.body));
        assert!(
            repo.list(Some(org), Some(CatalogKind::Image))
                .await?
                .is_empty(),
            "a deleted image leaves the list"
        );
        assert_eq!(
            repo.history(created.id).await?.len(),
            2,
            "the history stays"
        );
        // A new reference to a deleted image is refused (REQ-MCC-002).
        assert!(matches!(
            repo.create(
                org,
                CatalogKind::Profile,
                "worker-2",
                &profile("rust-198"),
                "alice"
            )
            .await,
            Err(Error::Conflict(_))
        ));
        Ok(())
    }
}
