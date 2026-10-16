Warning: truncated output (original token count: 36879)
Total output lines: 2455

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
    async fn create(&self, org_id: Uuid, kind: CatalogKind, slug: &str, body: &Value, actor: &str) -> Result<CatalogEntity>;
    /// Appends a version. `expected_version` must be the current one: two
    /// administrators editing the same entity do not silently overwrite each other.
    async fn new_version(&self, id: Uuid, expected_version: i32, body: &Value, actor: &str) -> Result<CatalogEntity>;
    /// The current version.
    async fn get(&self, id: Uuid) -> Result<CatalogEntity>;
    async fn get_version(&self, id: Uuid, version: i32) -> Result<CatalogEntity>;
    /// Every version, newest first.
    async fn history(&self, id: Uuid) -> Result<Vec<CatalogEntity>>;
    /// The current version of each entity, optionally narrowed.
    ///
    /// Deleted entities are not listed (model-catalog-cleanup, REQ-MCC-002): every reader of the catalog -- the controller's export,
    /// the credential resolution, the run checks -- sees a deleted entity as absent. [`Self::get`] and the history still return it.
    async fn list(&self, org_id: Option<Uuid>, kind: Option<CatalogKind>) -> Result<Vec<CatalogEntity>>;
    /// [`Self::list`] with the deleted entities too (for the page that shows them on request).
    async fn list_with_deleted(&self, org_id: Option<Uuid>, kind: Option<CatalogKind>) -> Result<Vec<CatalogEntity>>;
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
}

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

fn default_true() -> bool { true }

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
    let (login_type, login_url, token_field) = (body.login_type.as_deref(), body.login_url.as_deref(), body.token_field.as_deref());
    if login_type.is_none() && login_url.is_none() && token_field.is_none() {
        return Ok(());
    }
    let Some(login_type) = login_type else {
        return Err(invalid("login_type is required when login_url or token_field is set (basic, oauth2 or anonymous)"));
    };
    match login_type.to_ascii_lowercase().as_str() {
        "basic" | "oauth2" if body.secret_ref.is_none() => return Err(invalid("login_type basic and oauth2 send the credentials of the registry to login_url: set a secret on the registry")),
        "basic" | "oauth2" | "anonymous" => {}
        other => return Err(invalid(format!("login_type must be basic, oauth2 or anonymous, got {other:?}"))),
    }
    let Some(login_url) = login_url else {
        return Err(invalid("login_url is required with login_type: the address that gives the token"));
    };
    let (scheme, rest) = login_url.split_once("://").ok_or_else(|| invalid("login_url must be an http(s) URL"))?;
    if !matches!(scheme, "http" | "https") || login_url.contains(char::is_whitespace) {
        return Err(invalid("login_url must be an http(s) URL"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(invalid("login_url must not carry a user name or password: the credentials are the secret of the registry"));
    }
    if authority.is_empty() || authority.starts_with(':') || rest.contains('#') {
        return Err(invalid("login_url needs a host and no fragment"));
    }
    if scheme == "http" && body.url.starts_with("https://") {
        return Err(invalid("login_url is http but the registry is https: the token service must not be less protected than the registry"));
    }
    if let Some(field) = token_field
        && (field.is_empty() || !field.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')))
    {
        return Err(invalid("token_field is the name of a field of the answer: letters, digits, '_', '-', '.'"));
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
fn default_profile_max_attempts() -> u32 { 3 }
fn default_profile_escalation_depth() -> u32 { 1 }
fn default_profile_advisor_consultations_per_attempt() -> u32 { 1 }
fn default_profile_max_model_rounds() -> u32 { 32 }
fn default_profile_max_tool_calls() -> u32 { 256 }
fn default_profile_provider_retry_delay_seconds() -> u32 { 300 }
fn default_profile_max_model_limit_wait_seconds() -> u32 { 172_800 }

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileBody {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    purpose: String,
    ready: bool,
    capabilities: Vec<String>,
    #[serde(default)]
    allowed_tools: Vec<String>,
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
    #[serde(default = "default_profile_max_model_rounds")]
    max_model_rounds: u32,
    #[serde(default = "default_profile_max_tool_calls")]
    max_tool_calls: u32,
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
    let Some(set) = skills.and_then(|skills| skills.get("set")).filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let Some(set) = set.as_str() else {
        return Err(invalid("skills.set must be the name of a skill set"));
    };
    if !valid_slug(set) {
        return Err(invalid("skills.set must be the slug of a skill set"));
    }
    let own = |field: &str| skills.and_then(|skills| skills.get(field)).is_some_and(|value| !value.is_null());
    if own("notes") || own("tools") {
        return Err(invalid("skills.set cannot be combined with skills.notes or skills.tools: use a skill set or the deployment's own fields, not both"));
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
        return Err(invalid("process_ref must be the slug of a process definition"));
    }
    Ok(Some(process_ref.to_owned()))
}

fn strings_of(body: &Value, key: &str) -> Vec<String> {
    body.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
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
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// The roles a managed worker can take; an image names those it may serve.
const IMAGE_ROLES: [&str; 3] = ["explore", "propose", "coding"];

/// `[a-z0-9][a-z0-9.+-]*`: a tag on an image or in the stack dictionary.
fn valid_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    bytes.len() <= 63
        && bytes.first().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-'))
}

fn check_tags(field: &str, tags: &[String]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for tag in tags {
        if !valid_tag(tag) {
            return Err(invalid(format!("{field}: {tag:?} is not a tag (lowercase letters, digits, '.', '+' and '-', starting with a letter or digit)")));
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
        return Err(invalid(format!("image reference {reference:?} has no digest: a registered image is pinned as <name>@sha256:<64 hex digits>, a tag alone can move")));
    };
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(invalid(format!("image reference {reference:?}: a sha256 digest is 64 lowercase hex digits")));
    }
    let name_ok = !name.is_empty()
        && name.contains('/')
        && !name.starts_with(['/', ':', '.', '-'])
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':'));
    if !name_ok {
        return Err(invalid(format!("image reference {reference:?}: expected <registry host>/<repository>[:tag]@sha256:<digest>")));
    }
    Ok(())
}

/// `host[:port]` of a registry URL, lowercase. Only `http` and `https`, no credentials in the URL, no path: the address is the
/// registry's root, the repositories are named by the images.
pub fn registry_host(url: &str) -> Result<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).ok_or_else(|| invalid("registry url must be an http(s) URL"))?;
    let authority = rest.trim_end_matches('/');
    if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ']) {
        return Err(invalid("registry url must be <scheme>://<host>[:port], without a path, query or credentials"));
    }
    let (host, port) = authority.rsplit_once(':').map_or((authority, None), |(host, port)| (host, Some(port)));
    if host.is_empty() || port.is_some_and(|port| port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit())) {
        return Err(invalid("registry url has an empty host or a port that is not a number"));
    }
    Ok(authority.to_ascii_lowercase())
}

/// The host part of an image reference (`harbor.corp:5000/agents/rust@sha256:..` -> `harbor.corp:5000`).
pub fn reference_host(reference: &str) -> Option<String> {
    reference.split_once('/').map(|(host, _)| host.to_ascii_lowercase())
}

/// REQ-ARI-002 / REQ-ARI-006: an image may be registered from a registry that exists, is enabled, and is the host its reference
/// names. `registry` is the registry entity's body. A registry that is switched off keeps its images but takes no new ones, so
/// `must_be_enabled` is false for an edit that leaves the reference alone.
pub fn check_image_against_registry(image: &Value, registry_slug: &str, registry: &Value, must_be_enabled: bool) -> Result<()> {
    if must_be_enabled && registry.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Err(invalid(format!("registry {registry_slug} is disabled: no new image can be registered from it")));
    }
    let registry_host = registry_host(registry.get("url").and_then(Value::as_str).unwrap_or_default())?;
    let reference = image.get("reference").and_then(Value::as_str).unwrap_or_default();
    match reference_host(reference) {
        Some(host) if host == registry_host => Ok(()),
        other => Err(invalid(format!("image host {} is not the host of registry {registry_slug} ({registry_host})", other.as_deref().unwrap_or("(none)")))),
    }
}

/// A repository filter: lowercase name characters and `*`.
fn valid_repository_pattern(pattern: &str) -> bool {
    !pattern.is_empty() && pattern.len() <= 255 && pattern.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b'/' | b'*'))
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
            let body: SkillsetBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid skill set: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            if body.notes.as_deref().is_some_and(|notes| notes.chars().count() > 1500) {
                return Err(invalid("skill set notes are longer than 1500 characters"));
            }
            Ok(Vec::new())
        }
        CatalogKind::Provider => {
            let body: ProviderBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid provider: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            if body.kind != "openai-compatible" {
                return Err(invalid(format!("provider kind must be openai-compatible, got {}", body.kind)));
            }
            if !(body.base_url.starts_with("http://") || body.base_url.starts_with("https://")) {
                return Err(invalid("provider base_url must be an http(s) URL"));
            }
            non_empty("secret_ref.store", &body.secret_ref.store)?;
            non_empty("secret_ref.name", &body.secret_ref.name)?;
            Ok(Vec::new())
        }
        CatalogKind::Deployment => {
            if body.get("gateway_mode").is_some_and(|mode| !matches!(mode.as_str(), Some("shadow" | "enforce"))) {
                return Err(invalid("gateway_mode must be either shadow or enforce"));
            }
            let body: DeploymentBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid deployment: {e}")))?;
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
                        return Err(invalid("max_output_tokens must be set when token quota is enabled"));
                    };
                    // REQ-PLW-020: one response cannot be larger than the whole window, whatever the input is.
                    if max_output_tokens > limit {
                        return Err(invalid(format!(
                            "max_output_tokens ({max_output_tokens}) is larger than token_limit ({limit}): no request can be admitted; lower max_output_tokens to at most {limit} (and leave room for the input), or raise token_limit to at least {max_output_tokens}"
                        )));
                    }
                }
                _ => return Err(invalid("token_limit and token_window_seconds must be set together")),
            }
            if body.max_output_tokens.is_some_and(|limit| limit <= 0) {
                return Err(invalid("max_output_tokens must be greater than 0"));
            }
            if body.request_timeout_seconds.is_some_and(|seconds| !MODEL_REQUEST_TIMEOUT_SECONDS_RANGE.contains(&seconds)) {
                return Err(invalid(format!("request_timeout_seconds must be between {} and {} seconds", MODEL_REQUEST_TIMEOUT_SECONDS_RANGE.start(), MODEL_REQUEST_TIMEOUT_SECONDS_RANGE.end())));
            }
            if body.gateway_mode.as_deref().is_some_and(|mode| !matches!(mode, "shadow" | "enforce")) {
                return Err(invalid("gateway_mode must be either shadow or enforce"));
            }
            if let Some(breaker) = &body.provider_circuit_breaker {
                if !CIRCUIT_BREAKER_THRESHOLD_RANGE.contains(&breaker.failure_threshold) {
                    return Err(invalid(format!("provider_circuit_breaker.failure_threshold must be between {} and {}", CIRCUIT_BREAKER_THRESHOLD_RANGE.start(), CIRCUIT_BREAKER_THRESHOLD_RANGE.end())));
                }
                if !CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE.contains(&breaker.cooldown_seconds) {
                    return Err(invalid(format!("provider_circuit_breaker.cooldown_seconds must be between {} and {} seconds", CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE.start(), CIRCUIT_BREAKER_COOLDOWN_SECONDS_RANGE.end())));
                }
            }
            if !matches!(body.compatibility_profile.as_str(), "openai-chat-completions-v1" | "ollama-json-content-v1") {
                return Err(invalid(format!("unknown compatibility_profile {}", body.compatibility_profile)));
            }
            if body.max_concurrency == 0 {
                return Err(invalid("max_concurrency must be greater than 0"));
            }
            if let Some(skills) = &body.skills {
                let max_chars = skills.get("max_chars").and_then(Value::as_u64).unwrap_or(0);
                let form = skills.get("form").and_then(Value::as_str).unwrap_or("");
                if max_chars == 0 || !matches!(form, "json-call" | "native") {
                    return Err(invalid("skills needs max_chars > 0 and form json-call or native"));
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
                        return Err(invalid("skills.notes is longer than half of skills.max_chars; raise the budget or shorten the notes"));
                    }
                }
            }
            if let Some(history) = &body.history {
                let max_chars = history.get("max_chars").and_then(Value::as_u64).unwrap_or(0);
                if max_chars == 0 || history.as_object().is_none_or(|o| o.len() != 1) {
                    return Err(invalid("history needs exactly max_chars > 0"));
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
            let body: ProfileBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid profile: {e}")))?;
            // D17: a profile runs the image the catalog holds, never a reference typed into it. A profile without `image` is not saved,
            // and neither is one that still carries an `image_digest` string.
            if body.image.as_deref().is_none_or(str::is_empty) {
                return Err(invalid("a profile needs an image: choose one from the organization's images"));
            }
            if !body.image_digest.is_empty() {
                return Err(invalid("image_digest is no longer accepted in a profile: the image chosen from the organization's images gives the reference"));
            }
            non_empty("service_account", &body.service_account)?;
            if !matches!(body.isolation.as_str(), "standard" | "kata") {
                return Err(invalid(format!("isolation must be standard or kata, got {}", body.isolation)));
            }
            if body.deadline_seconds == 0 {
                return Err(invalid("deadline_seconds must be greater than 0"));
            }
            if body.max_attempts == 0 {
                return Err(invalid("max_attempts must be greater than 0"));
            }
            if !(1..=128).contains(&body.max_model_rounds) {
                return Err(invalid("max_model_rounds must be between 1 and 128"));
            }
            if !(1..=4096).contains(&body.max_tool_calls) {
                return Err(invalid("max_tool_calls must be between 1 and 4096"));
            }
            if body.max_provider_attempts.is_some_and(|limit| !(1..=100).contains(&limit)) {
                return Err(invalid("max_provider_attempts must be between 1 and 100"));
            }
            if body.escalation_depth > 1 {
                return Err(invalid("escalation_depth must not exceed 1"));
            }
            if body.provider_retry_delay_seconds > 3600 {
                return Err(invalid("provider_retry_delay_seconds must not exceed 3600"));
            }
            if body.max_model_limit_wait_seconds > 604_800 {
                return Err(invalid("max_model_limit_wait_seconds must not exceed 604800 (7 days)"));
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
            if let Some(advisor) = body.advisor_deployment.as_deref().filter(|value| !value.is_empty()) {
                if !valid_slug(advisor) {
                    return Err(invalid("advisor_deployment must be the slug of a model deployment"));
                }
                references.push((CatalogKind::Deployment, advisor.to_owned()));
            }
            Ok(references)
        }
        CatalogKind::Image => {
            let body: ImageBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid image: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            check_image_reference(&body.reference)?;
            check_tags("stack_tags", &body.stack_tags)?;
            check_tags("tags", &body.tags)?;
            if body.roles.is_empty() {
                return Err(invalid("an image must name at least one role it serves (explore, propose, coding)"));
            }
            check_tags("roles", &body.roles)?;
            if let Some(role) = body.roles.iter().find(|role| !IMAGE_ROLES.contains(&role.as_str())) {
                return Err(invalid(format!("image role must be explore, propose or coding, got {role}")));
            }
            if !valid_slug(&body.registry) {
                return Err(invalid("image.registry must be the slug of a registry of this organization"));
            }
            Ok(vec![(CatalogKind::Registry, body.registry)])
        }
        CatalogKind::Registry => {
            let body: RegistryBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid registry: {e}")))?;
            non_empty("display_name", &body.display_name)?;
            registry_host(&body.url)?;
            check_registry_login(&body)?;
            if let Some(secret) = &body.secret_ref {
                non_empty("secret_ref.store", &secret.store)?;
                non_empty("secret_ref.name", &secret.name)?;
            }
            for pattern in &body.discovery.repositories {
                if !valid_repository_pattern(pattern) {
                    return Err(invalid(format!("discovery.repositories: {pattern:?} is not a repository name or pattern (lowercase letters, digits, '.', '_', '-', '/', '*')")));
                }
            }
            if !body.discovery.use_catalog_api && body.discovery.repositories.iter().any(|name| name.contains('*')) {
                return Err(invalid("discovery.repositories: without the catalog API the names are exact, '*' is not allowed"));
            }
            if let Some(pattern) = body.discovery.tag_pattern.as_deref().filter(|pattern| !pattern.is_empty()) {
                regex::Regex::new(pattern).map_err(|e| invalid(format!("discovery.tag_pattern is not a valid regular expression: {e}")))?;
            }
            Ok(Vec::new())
        }
        CatalogKind::Process => {
            let body: ProcessDefinitionBody = serde_json::from_value(body.clone()).map_err(|e| invalid(format!("invalid process definition: {e}")))?;
            if body.stages.is_empty() {
                return Err(invalid("a process definition must name at least one stage"));
            }
            let mut names = std::collections::HashSet::new();
            let mut references = Vec::new();
            for stage in &body.stages {
                non_empty("stages[].name", &stage.name)?;
                if !names.insert(stage.name.clone()) {
                    return Err(invalid(format!("stage name {} is repeated", stage.name)));
…16879 tokens truncated…breaker is resilience policy, not a model capability: it does not revoke a check");
        let limited = verification_hash(&deployment(json!({"max_output_tokens": 300})), &provider);
        assert_ne!(without, limited);
        assert_ne!(limited, verification_hash(&deployment(json!({"max_output_tokens": 301})), &provider));
        assert_eq!(limited, verification_hash(&deployment(json!({"max_output_tokens": 300, "token_limit": 5000, "token_window_seconds": 60})), &provider), "the budget does not change what the model is asked");
    }

    /// The hash takes the secret by store and name: a new version of the same secret (a rotation, the recovery of a lost key) keeps the
    /// admissions of every deployment of the provider; another secret does not.
    #[test]
    fn a_new_version_of_the_same_secret_keeps_the_configuration_hash_and_another_secret_does_not() {
        let deployment = json!({"model_id": "m", "compatibility_profile": "openai-chat-completions-v1"});
        let provider = |name: &str, version: Option<u32>| {
            let mut secret = json!({"store": "platform", "name": name});
            if let Some(version) = version { secret["version"] = json!(version); }
            json!({"base_url": "http://p/v1", "secret_ref": secret})
        };
        let v3 = verification_hash(&deployment, &provider("key", Some(3)));
        assert_eq!(v3, verification_hash(&deployment, &provider("key", Some(4))), "the same secret under a new version is the same credential");
        assert_eq!(v3, verification_hash(&deployment, &provider("key", None)), "a reference without a version hashes alike");
        assert_ne!(v3, verification_hash(&deployment, &provider("other-key", Some(3))), "another secret is another credential");
        assert_ne!(v3, verification_hash(&deployment, &json!({"base_url": "http://elsewhere/v1", "secret_ref": {"store": "platform", "name": "key", "version": 3}})), "another endpoint is another configuration");
    }

    #[test]
    fn a_runtime_may_take_the_propose_role_and_no_role_that_does_not_exist() {
        for role in ["explore", "coding", "propose"] {
            assert!(validate_body(CatalogKind::Runtime, &runtime(role)).is_ok(), "{role}");
        }
        let error = validate_body(CatalogKind::Runtime, &runtime("reviewer")).unwrap_err().to_string();
        assert!(error.contains("propose"), "the message lists the roles there are: {error}");
    }

    /// The profile is the versioned owner of iteration limits; invalid bounds
    /// are rejected by the same pure validator used by catalog writes.
    #[test]
    fn profile_iteration_limits_are_validated() {
        let valid = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60,"max_attempts":3,"escalation_depth":1,"advisor_consultations_per_attempt":1});
        assert!(validate_body(CatalogKind::Profile, &valid).is_ok());

        for (field, good, bad) in [("max_model_rounds", 128, 129), ("max_tool_calls", 4096, 4097)] {
            let mut bounded = valid.clone();
            bounded[field] = json!(good);
            assert!(validate_body(CatalogKind::Profile, &bounded).is_ok(), "{field}={good}");
            bounded[field] = json!(bad);
            assert!(matches!(validate_body(CatalogKind::Profile, &bounded), Err(Error::InvalidInput(_))), "{field}={bad}");
        }

        let mut no_attempts = valid.clone();
        no_attempts["max_attempts"] = json!(0);
        assert!(matches!(validate_body(CatalogKind::Profile, &no_attempts), Err(Error::InvalidInput(_))));

        let mut too_deep = valid;
        too_deep["escalation_depth"] = json!(2);
        assert!(matches!(validate_body(CatalogKind::Profile, &too_deep), Err(Error::InvalidInput(_))));
    }

    #[test]
    fn optional_provider_attempt_limit_is_bounded_and_legacy_profiles_remain_valid() {
        let mut profile = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
        assert!(validate_body(CatalogKind::Profile, &profile).is_ok());
        profile["max_provider_attempts"] = Value::Null;
        assert!(validate_body(CatalogKind::Profile, &profile).is_ok());
        for limit in [1, 5, 100] {
            profile["max_provider_attempts"] = json!(limit);
            assert!(validate_body(CatalogKind::Profile, &profile).is_ok(), "limit {limit}");
        }
        for limit in [0, 101] {
            profile["max_provider_attempts"] = json!(limit);
            assert!(matches!(validate_body(CatalogKind::Profile, &profile), Err(Error::InvalidInput(_))), "limit {limit}");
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
            ("a repeated stage name", json!({"stages": [{"name": "locate", "kind": "platform"}, {"name": "locate", "kind": "platform"}]})),
            ("an unknown stage kind", json!({"stages": [{"name": "locate", "kind": "carrier-pigeon"}]})),
            ("a model stage without a skill", json!({"stages": [{"name": "plan", "kind": "model", "skills": []}]})),
            ("a platform stage naming a skill", json!({"stages": [{"name": "locate", "kind": "platform", "skills": ["x"]}]})),
            ("an empty stage name", json!({"stages": [{"name": "  ", "kind": "platform"}]})),
        ] {
            assert!(matches!(validate_body(CatalogKind::Process, &body), Err(Error::InvalidInput(_))), "{label} must be refused");
        }
    }

    /// REQ-ACI-003: a stage maps a failure class to one of its own skill variants; a class that is not a
    /// failure class, a variant the stage does not list, and variants on a platform stage are refused.
    #[test]
    fn stage_variants_name_real_classes_and_the_stages_own_skills() {
        let body = |stage: serde_json::Value| json!({"display_name": "p", "stages": [stage]});
        let model = |variants: serde_json::Value| json!({"name": "edit", "kind": "model", "skills": ["edit-plain", "edit-compiler"], "variants": variants});
        assert!(validate_body(CatalogKind::Process, &body(model(json!({"compile_error": "edit-compiler"})))).is_ok());
        for (label, stage) in [
            ("an unknown class", model(json!({"compile_failure": "edit-compiler"}))),
            ("a variant the stage does not list", model(json!({"compile_error": "edit-elsewhere"}))),
            ("variants on a platform stage", json!({"name": "locate", "kind": "platform", "variants": {"compile_error": "edit-compiler"}})),
        ] {
            assert!(matches!(validate_body(CatalogKind::Process, &body(stage)), Err(Error::InvalidInput(_))), "{label} must be refused");
        }
    }

    /// REQ-ACI-011: the pause before a provider retry is bounded -- the platform caps it at an hour, so a profile
    /// that asks for more is refused when it is saved, not silently cut at dispatch.
    #[test]
    fn a_profile_cannot_ask_for_a_provider_pause_longer_than_the_platform_allows() {
        let base = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
        assert!(validate_body(CatalogKind::Profile, &base).is_ok(), "the setting is optional");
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
        let base = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"worker-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
        assert!(validate_body(CatalogKind::Profile, &base).is_ok(), "process_ref is optional");

        let mut with_ref = base.clone();
        with_ref["process_ref"] = json!("weak-model-cycle");
        assert!(validate_body(CatalogKind::Profile, &with_ref).is_ok());

        let mut bad_ref = base;
        bad_ref["process_ref"] = json!("Not A Slug");
        assert!(matches!(validate_body(CatalogKind::Profile, &bad_ref), Err(Error::InvalidInput(_))));
    }
}

#[cfg(test)]
mod image_tests {
    use super::tests::{org, reset, SERIAL};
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

    /// REQ-ARI-001: the reference must pin a digest, and "pin" is a format, not a substring.
    #[test]
    fn an_image_reference_must_carry_a_well_formed_digest() {
        assert!(validate_body(CatalogKind::Image, &image(&pinned())).is_ok());
        assert!(validate_body(CatalogKind::Image, &image(&format!("harbor.corp:5000/agents/rust:1.98@{DIGEST}"))).is_ok(), "a host:port and a source tag are fine");
        for (label, reference) in [
            ("a tag only", "registry.example/agents/rust:latest".to_owned()),
            ("a tag that mentions sha256", "registry.example/agents/rust:sha256".to_owned()),
            ("sha256 without the @", format!("registry.example/agents/rust{DIGEST}")),
            ("a truncated digest", "registry.example/agents/rust@sha256:abc".to_owned()),
            ("an upper-case digest", format!("registry.example/agents/rust@sha256:{}", "ABCDEF0123456789".repeat(4))),
            ("a non-hex digest", format!("registry.example/agents/rust@sha256:{}", "g".repeat(64))),
            ("a digest with trailing text", format!("registry.example/agents/rust@{DIGEST} --privileged")),
            ("no repository", format!("@{DIGEST}")),
            ("no registry host", format!("rust@{DIGEST}")),
        ] {
            let error = validate_body(CatalogKind::Image, &image(&reference)).expect_err(label);
            assert!(matches!(error, Error::InvalidInput(_)), "{label}: {error:?}");
        }
        let message = validate_body(CatalogKind::Image, &image("registry.example/agents/rust:latest")).unwrap_err().to_string();
        assert!(message.contains("digest"), "the refusal explains that a digest is needed: {message}");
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
            ("a repeated stack tag", with("stack_tags", json!(["rust", "rust"]))),
            ("a role that does not exist", with("roles", json!(["coding", "reviewer"]))),
            ("no roles", with("roles", json!([]))),
            ("an empty name", with("display_name", json!("  "))),
            ("an unknown field", with("image_digest", json!("x"))),
            ("a registry that is not a slug", with("registry", json!("Corp Harbor"))),
            ("no registry", { let mut body = image(&pinned()); body.as_object_mut().unwrap().remove("registry"); body }),
        ] {
            assert!(matches!(validate_body(CatalogKind::Image, &body), Err(Error::InvalidInput(_))), "{label} must be refused");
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
        for tag in ["rust", "java", "kotlin", "node", "typescript", "react", "python", "go"] {
            assert!(defaults.iter().any(|t| t == tag), "the default dictionary has {tag}: {defaults:?}");
        }

        repo.create(one, CatalogKind::Registry, "corp-harbor", &registry("https://harbor.corp"), "alice").await?;
        // Catalog slugs of every kind but deployments are platform-wide, so the second organization's registry has a slug of its own.
        repo.create(two, CatalogKind::Registry, "harbor-two", &registry("https://harbor.corp"), "alice").await?;
        let created = repo.create(one, CatalogKind::Image, "rust-198", &image(&pinned()), "alice").await?;
        assert_eq!((created.kind, created.version), (CatalogKind::Image, 1));

        let mut typo = image(&pinned());
        typo["stack_tags"] = json!(["rustt"]);
        let error = repo.create(one, CatalogKind::Image, "rust-typo", &typo, "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(error.to_string().contains("rustt"), "the refusal names the tag: {error}");
        let edit_error = repo.new_version(created.id, 1, &typo, "alice").await.unwrap_err();
        assert!(edit_error.to_string().contains("rustt"), "an edit is held to the dictionary as well: {edit_error}");

        // An administrator adds the tag; the same body is then accepted, in this organization only.
        let mut extended = defaults.clone();
        extended.push("rustt".to_owned());
        repo.set_stack_tags(one, &extended).await?;
        repo.create(one, CatalogKind::Image, "rust-typo", &typo, "alice").await?;
        let mut typo_two = typo.clone();
        typo_two["registry"] = json!("harbor-two");
        let other = repo.create(two, CatalogKind::Image, "rust-typo-two", &typo_two, "alice").await.unwrap_err();
        assert!(other.to_string().contains("rustt"), "another organization's dictionary is unchanged: {other}");

        // A badly formed dictionary is refused and leaves the old one.
        for bad in [vec!["Rust".to_owned()], vec!["go".to_owned(), "go".to_owned()], vec![String::new()]] {
            assert!(matches!(repo.set_stack_tags(one, &bad).await, Err(Error::InvalidInput(_))), "{bad:?}");
        }
        assert_eq!(repo.stack_tags(one).await?, { let mut e = extended; e.sort(); e });
        Ok(())
    }

    /// REQ-ARI-006 / D3a-D3b: the address and the search filters of a registry are held to a shape.
    #[test]
    fn a_registry_body_is_held_to_its_shape() {
        assert!(validate_body(CatalogKind::Registry, &registry("https://harbor.corp")).is_ok());
        assert!(validate_body(CatalogKind::Registry, &registry("http://127.0.0.1:5000/")).is_ok(), "a port and a trailing slash are fine");
        let minimal = json!({"display_name": "Open", "url": "https://ghcr.io", "enabled": true});
        assert!(validate_body(CatalogKind::Registry, &minimal).is_ok(), "credentials and filters are optional");
        let with = |field: &str, value: Value| {
            let mut body = registry("https://harbor.corp");
            body[field] = value;
            body
        };
        let discovery = |value: Value| with("discovery", value);
        for (label, body) in [
            ("a url without a scheme", with("url", json!("harbor.corp"))),
            ("a url with a path", with("url", json!("https://harbor.corp/v2"))),
            ("a url with credentials", with("url", json!("https://user:pw@harbor.corp"))),
            ("an ftp url", with("url", json!("ftp://harbor.corp"))),
            ("a port that is not a number", with("url", json!("https://harbor.corp:abc"))),
            ("an empty name", with("display_name", json!(" "))),
            ("a secret ref without a name", with("secret_ref", json!({"store": "platform", "name": ""}))),
            ("a tag pattern that is not a regex", discovery(json!({"tag_pattern": "([", "repositories": [], "use_catalog_api": true}))),
            ("a repository pattern with spaces", discovery(json!({"repositories": ["agents /*"]}))),
            ("a wildcard without the catalog api", discovery(json!({"repositories": ["agents/*"], "use_catalog_api": false}))),
            ("an unknown field", with("password", json!("x"))),
        ] {
            assert!(matches!(validate_body(CatalogKind::Registry, &body), Err(Error::InvalidInput(_))), "{label} must be refused");
        }
        assert!(validate_body(CatalogKind::Registry, &discovery(json!({"repositories": ["agents/rust", "platform/worker"], "use_catalog_api": false}))).is_ok(), "exact names need no catalog api");
        assert!(registry_host("HTTPS://x").is_err(), "the scheme is lower case, as in a url a person types");
        assert_eq!(registry_host("https://Harbor.Corp:5000/").unwrap(), "harbor.corp:5000");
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
        let harbor = repo.create(one, CatalogKind::Registry, "corp-harbor", &registry("https://harbor.corp"), "alice").await?;
        repo.create(one, CatalogKind::Registry, "ghcr", &json!({"display_name": "GHCR", "url": "https://ghcr.io", "enabled": true}), "alice").await?;
        repo.create(two, CatalogKind::Registry, "other-org", &registry("https://harbor.corp"), "alice").await?;

        // No registry of that name, a registry of another organization, and a host that is not the registry's.
        let mut unknown = image(&pinned());
        unknown["registry"] = json!("no-such-registry");
        let error = repo.create(one, CatalogKind::Image, "i-unknown", &unknown, "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("no-such-registry"), "{error:?}");
        let mut foreign = image(&pinned());
        foreign["registry"] = json!("other-org");
        assert!(matches!(repo.create(one, CatalogKind::Image, "i-foreign", &foreign, "alice").await, Err(Error::InvalidInput(_))), "another organization's registry is not ours");
        let mut elsewhere = image(&format!("ghcr.io/agents/rust@{DIGEST}"));
        elsewhere["registry"] = json!("corp-harbor");
        let error = repo.create(one, CatalogKind::Image, "i-elsewhere", &elsewhere, "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(error.to_string().contains("ghcr.io") && error.to_string().contains("harbor.corp"), "the refusal names both hosts: {error}");
        // The same reference is fine under the registry whose host it is.
        elsewhere["registry"] = json!("ghcr");
        repo.create(one, CatalogKind::Image, "i-ghcr", &elsewhere, "alice").await?;

        let created = repo.create(one, CatalogKind::Image, "rust-198", &image(&pinned()), "alice").await?;
        let refused = repo.delete(harbor.id, 1, "alice").await.unwrap_err();
        assert!(matches!(refused, Error::Conflict(_)) && refused.to_string().contains("image rust-198"), "the registry under an image stays and the refusal names the image: {refused:?}");

        // Switched off: the image stays, an edit that keeps the reference is fine, a new image is refused.
        let mut off = registry("https://harbor.corp");
        off["enabled"] = json!(false);
        repo.new_version(harbor.id, 1, &off, "alice").await?;
        let mut renamed = image(&pinned());
        renamed["display_name"] = json!("Rust 1.98 (renamed)");
        repo.new_version(created.id, 1, &renamed, "alice").await?;
        let error = repo.create(one, CatalogKind::Image, "rust-199", &image(&pinned()), "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("disabled"), "{error:?}");
        let mut moved = renamed.clone();
        moved["reference"] = json!(format!("harbor.corp/agents/other@{DIGEST}"));
        assert!(matches!(repo.new_version(created.id, 2, &moved, "alice").await, Err(Error::InvalidInput(_))), "pointing the image at another reference counts as registering it anew");
        assert!(repo.list(Some(one), Some(CatalogKind::Image)).await?.iter().any(|e| e.slug == "rust-198"), "switching a registry off removes no image");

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
        repo.create(org, CatalogKind::Registry, "corp-harbor", &registry("https://harbor.corp"), "alice").await?;
        let mut explore_only = image(&pinned());
        explore_only["roles"] = json!(["explore"]);
        repo.create(org, CatalogKind::Image, "explore-img", &explore_only, "alice").await?;
        let mut coding_too = image(&pinned());
        coding_too["roles"] = json!(["coding", "explore"]);
        repo.create(org, CatalogKind::Image, "coding-img", &coding_too, "alice").await?;
        repo.create(org, CatalogKind::Provider, "ollama", &provider_body(), "alice").await?;
        repo.create(org, CatalogKind::Deployment, "qwen", &json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false}), "alice").await?;
        let profile = |image: Option<&str>, digest: Option<&str>| {
            let mut body = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
            if let Some(image) = image { body["image"] = json!(image); }
            if let Some(digest) = digest { body["image_digest"] = json!(digest); }
            body
        };
        let runtime = |profile: &str, role: &str| json!({"profile_id": profile, "profile_version": 1, "role": role, "deployment": "qwen", "priority": 1, "max_concurrency": 1, "enabled": true});

        // A profile with neither an image nor a digest is refused and says to choose an image; the old way, a digest string, is refused too.
        let error = repo.create(org, CatalogKind::Profile, "nothing", &profile(None, None), "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("image"), "{error:?}");
        let error = repo.create(org, CatalogKind::Profile, "legacy", &profile(None, Some("old@sha256:abc")), "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("choose one"), "an image_digest alone does not make a profile: {error:?}");
        let error = repo.create(org, CatalogKind::Profile, "both", &profile(Some("coding-img"), Some("old@sha256:abc")), "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("image_digest"), "a digest beside an image is not carried along: {error:?}");

        // A runtime gives the profile a role its image does not serve.
        let worker = repo.create(org, CatalogKind::Profile, "worker", &profile(Some("explore-img"), None), "alice").await?;
        let error = repo.create(org, CatalogKind::Runtime, "worker-coding", &runtime("worker", "coding"), "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(error.to_string().contains("explore-img") && error.to_string().contains("coding"), "the refusal names the image and the role: {error}");
        repo.create(org, CatalogKind::Runtime, "worker-explore", &runtime("worker", "explore"), "alice").await?;

        // A profile moves to an image that does not serve a role a runtime already gives it.
        let mut moved = profile(Some("coding-img"), None);
        moved["ready"] = json!(false);
        let moved_version = repo.new_version(worker.id, 1, &moved, "alice").await?;
        assert_eq!(moved_version.version, 2, "coding-img serves explore as well, so the move is fine");
        let moved_back = repo.new_version(worker.id, 2, &profile(Some("explore-img"), None), "alice").await;
        assert!(moved_back.is_ok(), "explore-img serves the runtime's explore role: {moved_back:?}");
        repo.create(org, CatalogKind::Runtime, "worker-coding-2", &runtime("worker", "coding"), "alice").await.unwrap_err();
        let error = repo.new_version(worker.id, 3, &profile(Some("coding-img"), None), "alice").await;
        assert!(error.is_ok(), "coding-img serves both: {error:?}");
        repo.create(org, CatalogKind::Runtime, "worker-coding-ok", &runtime("worker", "coding"), "alice").await?;
        let error = repo.new_version(worker.id, 4, &profile(Some("explore-img"), None), "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)), "{error:?}");
        assert!(error.to_string().contains("worker-coding-ok") && error.to_string().contains("explore-img"), "the refusal names the runtime and the image: {error}");
        Ok(())
    }

    /// registry-bearer-auth 1.1 (REQ-ARI-009): a registry that hands out tokens says how to get one -- a type, the address, the field of the
    /// answer -- and the settings are checked where they are saved: all or none, a known type, an address with no credentials in it that is no
    /// less protected than the registry, a secret for `basic`. The settings of a registry survive a save as typed; one without them is as before.
    #[tokio::test]
    async fn a_registry_that_hands_out_tokens_names_how_to_get_one_and_the_settings_are_checked() -> Result<()> {
        let _turn = SERIAL.lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        reset(&pool).await;
        let org = org(&pool).await;
        let repo = PostgresModelCatalogRepository::new(pool);
        let harbor = |extra: Value| {
            let mut body = registry("https://harbor.corp");
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            body
        };
        let url = "https://harbor.corp/service/token?service=harbor-registry&client-id=platform&offline_token=true";

        let made = repo.create(org, CatalogKind::Registry, "harbor", &harbor(json!({"login_type": "Basic", "login_url": url, "token_field": "access_token"})), "alice").await?;
        assert_eq!((made.body["login_type"].clone(), made.body["login_url"].clone(), made.body["token_field"].clone()), (json!("Basic"), json!(url), json!("access_token")));
        assert_eq!(repo.get(made.id).await?.body, made.body, "kept as typed");
        // Anonymous needs no secret, and no field means `token`; a registry with none of it is as before.
        let mut public = registry("https://registry.example");
        public.as_object_mut().unwrap().remove("secret_ref");
        public.as_object_mut().unwrap().extend(json!({"login_type": "anonymous", "login_url": "https://auth.example/token?service=registry.example"}).as_object().unwrap().clone());
        assert!(validate_body(CatalogKind::Registry, &public).is_ok());
        let oauth = harbor(json!({"login_type": "OAuth2", "login_url": "https://auth.corp/oauth/token"}));
        assert!(validate_body(CatalogKind::Registry, &oauth).is_ok(), "oauth2 with a secret, in any case, is valid");
        assert!(validate_body(CatalogKind::Registry, &registry("https://harbor.corp")).is_ok(), "a registry without token settings is valid as it was");
        // A local registry on http may name an http token address; an https registry may not.
        let mut local = registry("http://localhost:5001");
        local.as_object_mut().unwrap().extend(json!({"login_type": "basic", "login_url": "http://localhost:5001/token"}).as_object().unwrap().clone());
        assert!(validate_body(CatalogKind::Registry, &local).is_ok());

        for (label, extra, needle) in [
            ("a type without an address", json!({"login_type": "basic"}), "login_url"),
            ("an address without a type", json!({"login_url": url}), "login_type"),
            ("a field name without a type", json!({"token_field": "token"}), "login_type"),
            ("an unknown type", json!({"login_type": "kerberos", "login_url": url}), "oauth2 or anonymous"),
            ("oauth2 with no secret on the registry", json!({"login_type": "oauth2", "login_url": url, "secret_ref": null}), "secret"),
            ("a password in the address of an oauth2 login", json!({"login_type": "oauth2", "login_url": "https://puller:secret-pw@harbor.corp/token"}), "user name or password"),
            ("basic with no secret on the registry", json!({"login_type": "basic", "login_url": url, "secret_ref": null}), "secret"),
            ("a password in the address", json!({"login_type": "basic", "login_url": "https://puller:secret-pw@harbor.corp/service/token"}), "user name or password"),
            ("a user name in the address", json!({"login_type": "basic", "login_url": "https://puller@harbor.corp/service/token"}), "user name or password"),
            ("not an http address", json!({"login_type": "basic", "login_url": "ftp://harbor.corp/token"}), "http(s)"),
            ("no scheme", json!({"login_type": "basic", "login_url": "harbor.corp/token"}), "http(s)"),
            ("no host", json!({"login_type": "basic", "login_url": "https:///token"}), "host"),
            ("a fragment", json!({"login_type": "basic", "login_url": "https://harbor.corp/token#x"}), "fragment"),
            ("http token address for an https registry", json!({"login_type": "basic", "login_url": "http://harbor.corp/token"}), "less protected"),
            ("an empty field name", json!({"login_type": "basic", "login_url": url, "token_field": ""}), "token_field"),
            ("a field name with a space", json!({"login_type": "basic", "login_url": url, "token_field": "access token"}), "token_field"),
        ] {
            let mut body = harbor(json!({}));
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            if body["secret_ref"].is_null() {
                body.as_object_mut().unwrap().remove("secret_ref");
            }
            let error = validate_body(CatalogKind::Registry, &body).expect_err(label).to_string();
            assert!(error.contains(needle), "{label}: the refusal says {needle:?}: {error}");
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
        repo.create(org, CatalogKind::Registry, "corp-harbor", &registry("https://harbor.corp"), "alice").await?;
        repo.create(org, CatalogKind::Image, "coding-img", &image(&pinned()), "alice").await?;
        let modern = json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image":"coding-img","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
        let stored = repo.create(org, CatalogKind::Profile, "worker", &modern, "alice").await?;
        // The row as it was written by the platform of before: the image string, no image.
        let legacy = json!({"display_name":"Worker","purpose":"Coding","ready":true,"capabilities":[],"isolation":"standard","image_digest":"old@sha256:abc","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
        sqlx::query("UPDATE catalog_entity_version SET body = $2 WHERE entity_id = $1 AND version = 1").bind(stored.id).bind(&legacy).execute(&pool).await.unwrap();
        assert_eq!(repo.get(stored.id).await?.body, legacy, "the old row is read as it is");

        // Switching it on, or editing anything else, is not enough: it needs an image.
        let mut toggled = legacy.clone();
        toggled["ready"] = json!(false);
        let error = repo.new_version(stored.id, 1, &toggled, "alice").await.unwrap_err();
        assert!(matches!(error, Error::InvalidInput(_)) && error.to_string().contains("choose one"), "{error:?}");
        // With an image chosen and the old string dropped it is saved.
        let mut chosen = legacy.clone();
        chosen.as_object_mut().unwrap().remove("image_digest");
        chosen["image"] = json!("coding-img");
        let saved = repo.new_version(stored.id, 1, &chosen, "alice").await?;
        assert_eq!((saved.version, saved.body["image"].clone()), (2, json!("coding-img")));
        // The string kept beside the image is refused: the reference comes from the image.
        let mut kept = chosen.clone();
        kept["image_digest"] = json!("old@sha256:abc");
        assert!(matches!(repo.new_version(stored.id, 2, &kept, "alice").await, Err(Error::InvalidInput(_))));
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
        repo.create(org, CatalogKind::Registry, "corp-harbor", &registry("https://harbor.corp"), "alice").await?;
        let created = repo.create(org, CatalogKind::Image, "rust-198", &image(&pinned()), "alice").await?;

        let profile = |image: &str| json!({"display_name":"Worker","purpose":"Coding","ready":false,"capabilities":[],"isolation":"standard","image": image,"service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60});
        let dangling = repo.create(org, CatalogKind::Profile, "worker", &profile("no-such-image"), "alice").await.unwrap_err();
        assert!(matches!(dangling, Error::InvalidInput(_)), "a profile cannot point at an image that does not exist: {dangling:?}");
        let worker = repo.create(org, CatalogKind::Profile, "worker", &profile("rust-198"), "alice").await?;

        let refused = repo.delete(created.id, 1, "alice").await.unwrap_err();
        assert!(matches!(refused, Error::Conflict(_)), "{refused:?}");
        assert!(refused.to_string().contains("profile worker"), "the refusal names the profile: {refused}");
        assert!(!is_deleted(&repo.get(created.id).await?.body), "a refused deletion changes nothing");

        repo.delete(worker.id, 1, "alice").await?;
        let deleted = repo.delete(created.id, 1, "alice").await?;
        assert!(is_deleted(&deleted.body));
        assert!(repo.list(Some(org), Some(CatalogKind::Image)).await?.is_empty(), "a deleted image leaves the list");
        assert_eq!(repo.history(created.id).await?.len(), 2, "the history stays");
        // A new reference to a deleted image is refused (REQ-MCC-002).
        assert!(matches!(repo.create(org, CatalogKind::Profile, "worker-2", &profile("rust-198"), "alice").await, Err(Error::Conflict(_))));
        Ok(())
    }
}
