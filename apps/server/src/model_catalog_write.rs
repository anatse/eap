//! The one write path for the model catalog (model-catalog-selfservice,
//! REQ-MCS-001): creating and versioning a catalog entity lives once, here.
//! The administrator REST (`crate::model_catalog`) and the MCP tools (through
//! [`agentgw::ModelCatalogWriteService`]) are presenters over it -- each
//! authenticates and translates failures to its own shape, and neither can
//! grow a second validation copy that drifts from the other.
//!
//! No axum here: every failure is a `common::Error`, which is exactly the
//! type the traits already speak (`metadata::ModelCatalogRepository` returns
//! it too). REST turns it into HTTP in one place, `error_response`.

use crate::state::AppState;
/// The specs the trait shares with the tools; re-exported so every server-side
/// caller names one path for them.
pub use agentgw::model_catalog_service::{CatalogCreateSpec, CatalogVersionSpec};
use common::{Error, SecretId};
use metadata::{CatalogEntity, CatalogKind};
use serde_json::Value;
use uuid::Uuid;

/// Creates version 1 of an entity. The chain is the one the REST surface has
/// always run: MCP connections are made elsewhere, a profile identifies
/// itself, a platform secret exists, skill tools and process stages name what
/// the platform really has, an assignment stays inside the organization, an
/// image points at a manifest its registry actually serves, an enabled
/// deployment has passed verification (or an explicit, recorded acceptance) --
/// then the write, then the `created` audit event.
pub(crate) async fn create_catalog_entity(state: &AppState, actor: &str, spec: CatalogCreateSpec) -> Result<CatalogEntity, Error> {
    let org_id = spec.org_id;
    if spec.kind == CatalogKind::McpConnection {
        return Err(Error::InvalidInput("register MCP connections through /orgs/{id}/mcp-connections".into()));
    }
    validate_profile_identity(spec.kind, &spec.body)?;
    require_platform_secret(state, org_id, spec.kind, &spec.body).await?;
    require_known_skill_tools(spec.kind, &spec.body)?;
    require_known_process_stages(spec.kind, &spec.body)?;
    check_assignment(state, org_id, spec.kind, &spec.body).await?;
    let verified_image;
    let request_body = if spec.kind == CatalogKind::Image {
        verified_image = verified_image_body(state, org_id, &spec.body, None).await?;
        &verified_image
    } else {
        &spec.body
    };
    let gate = verification_gate(state, org_id, spec.kind, None, &spec.body, spec.accept_unverified).await?;
    // An assignment has no name of its own worth typing: it is named by what it says.
    let slug = if spec.kind == CatalogKind::Assignment && spec.slug.trim().is_empty() { assignment_slug(&spec.body) } else { spec.slug.clone() };
    let entity = state.model_catalog.create(org_id, spec.kind, &slug, request_body, actor).await?;
    if let Gate::Override(hash) = gate {
        accept_unverified(state, &entity, &hash, actor, spec.reason.as_deref().unwrap_or("accepted by the administrator")).await;
    }
    crate::model_catalog::record(state, org_id, Some(&entity), "created", actor).await;
    Ok(entity)
}

/// Appends a version. `current` is the row the caller read before its
/// authorization check: the CAS base and the gate's `previous` are that one
/// row, never a second fetch between check and write. The chain is the same
/// as creation's, against the entity's own kind. A deployment version write
/// wakes the durable budget waits in the database itself, and the `versioned`
/// audit event carries the actor.
pub(crate) async fn new_catalog_entity_version(state: &AppState, actor: &str, current: &CatalogEntity, spec: CatalogVersionSpec) -> Result<CatalogEntity, Error> {
    let (id, org_id, kind) = (current.id, current.org_id, current.kind);
    if kind == CatalogKind::McpConnection {
        return Err(Error::InvalidInput("edit MCP connections through the organization MCP connection API".into()));
    }
    validate_profile_identity(kind, &spec.body)?;
    require_platform_secret(state, org_id, kind, &spec.body).await?;
    require_known_skill_tools(kind, &spec.body)?;
    require_known_process_stages(kind, &spec.body)?;
    check_assignment(state, org_id, kind, &spec.body).await?;
    let verified_image;
    let request_body = if kind == CatalogKind::Image {
        verified_image = verified_image_body(state, org_id, &spec.body, Some(&current.body)).await?;
        &verified_image
    } else {
        &spec.body
    };
    let gate = verification_gate(state, org_id, kind, Some(current), &spec.body, spec.accept_unverified).await?;
    let entity = state.model_catalog.new_version(id, spec.expected_version, request_body, actor).await?;
    if kind == CatalogKind::Deployment {
        // A catalog version can raise a quota or turn it off. Wake durable
        // budget waits in the database itself; periodic reconciliation then
        // covers a controller or event-bus outage.
        if let Err(error) = sqlx::query("UPDATE managed_job_intent SET budget_retry_at = now(), updated_at = now() WHERE state = 'waiting_budget'")
            .execute(&state.db_pool).await
        {
            tracing::error!(%error, deployment_id = %id, "failed to wake managed budget waits after deployment change");
        }
    }
    if let Gate::Override(hash) = gate {
        accept_unverified(state, &entity, &hash, actor, spec.reason.as_deref().unwrap_or("accepted by the administrator")).await;
    }
    crate::model_catalog::record(state, entity.org_id, Some(&entity), "versioned", actor).await;
    Ok(entity)
}

// ---- the shared chain, one step per check -----------------------------------

/// A profile must identify itself: a display name and a purpose, because the
/// profile picker and the assignments page are made of them (`REQ-MPA-001`,
/// `model-catalog-selfservice` REQ-MCS-003).
fn validate_profile_identity(kind: CatalogKind, body: &Value) -> Result<(), Error> {
    if kind != CatalogKind::Profile {
        return Ok(());
    }
    for field in ["display_name", "purpose"] {
        if body.get(field).and_then(Value::as_str).is_none_or(|value| value.trim().is_empty()) {
            return Err(Error::InvalidInput(format!("profile {field} must not be empty")));
        }
    }
    Ok(())
}

/// The tools a deployment's skills profile chooses, checked against the tools the
/// platform really has (`model-skill-binding` REQ-MSB-003). Names are written the
/// way the worker matches them, `mcp__<registered name>`: a bare or misspelt name
/// would match nothing and leave the model without that tool and without an error.
/// Returns the reason the list is refused, or `None` when it is acceptable.
pub(crate) fn skill_tool_problem(body: &Value, registered: &[String]) -> Option<String> {
    let tools = body.get("skills")?.get("tools")?.as_array()?;
    let mut seen: Vec<&str> = Vec::new();
    for tool in tools {
        let Some(name) = tool.as_str() else {
            return Some("skills.tools must be a list of tool names (text)".to_owned());
        };
        let known = name.strip_prefix("mcp__").is_some_and(|bare| registered.iter().any(|r| r == bare));
        if !known {
            return Some(format!("skills.tools names {name}, which is not a tool of this platform (write tools as mcp__<name>, for example mcp__get_requirement)"));
        }
        if seen.contains(&name) {
            return Some(format!("skills.tools names {name} twice"));
        }
        seen.push(name);
    }
    None
}

/// Applies [`skill_tool_problem`] to a deployment about to be written.
pub(crate) fn require_known_skill_tools(kind: CatalogKind, body: &Value) -> Result<(), Error> {
    // A deployment names its tools under `skills.tools`; a skill set names them at the top.
    let subject = match kind {
        CatalogKind::Deployment => body.clone(),
        CatalogKind::Skillset => serde_json::json!({ "skills": { "tools": body.get("tools").cloned().unwrap_or(Value::Null) } }),
        _ => return Ok(()),
    };
    let registered: Vec<String> = agentgw::AgentGateway::registered_tool_names().into_iter().map(|tool| tool.name).collect();
    match skill_tool_problem(&subject, &registered) {
        Some(problem) => Err(Error::InvalidInput(problem)),
        None => Ok(()),
    }
}

/// agent-coding-iteration REQ-ACI-019: a `process-definition`'s stages name a
/// `platform` primitive or `model` tools the platform really has -- the
/// cross-reference check `metadata::model_catalog::validate_body` cannot do
/// itself (it does not know the controller's primitive list or agentgw's
/// tool registry, the same crate-boundary reason `skill_tool_problem` above
/// is a server-side check, not a metadata one). Whether a stage's `skills`
/// name an existing skill set is checked already, by `require_references`
/// (the same mechanism `skills.set` uses), not here.
pub(crate) fn process_stage_problem(body: &Value, registered_tools: &[String]) -> Option<String> {
    let stages = body.get("stages")?.as_array()?;
    for stage in stages {
        let name = stage.get("name").and_then(Value::as_str).unwrap_or("");
        if stage.get("kind").and_then(Value::as_str) == Some("platform")
            && !agent_controller_core::KNOWN_PLATFORM_STAGE_NAMES.contains(&name)
        {
            return Some(format!(
                "stage {name} names a platform primitive the controller does not have (known: {})",
                agent_controller_core::KNOWN_PLATFORM_STAGE_NAMES.join(", ")
            ));
        }
        let Some(tools) = stage.get("tools").and_then(Value::as_array) else { continue };
        for tool in tools {
            let Some(tool_name) = tool.as_str() else {
                return Some(format!("stage {name} names a tool that is not text"));
            };
            let known = tool_name.strip_prefix("mcp__").is_some_and(|bare| registered_tools.iter().any(|r| r == bare));
            if !known {
                return Some(format!("stage {name} names {tool_name}, which is not a tool of this platform (write tools as mcp__<name>)"));
            }
        }
    }
    None
}

/// Applies [`process_stage_problem`] to a `process-definition` about to be written.
pub(crate) fn require_known_process_stages(kind: CatalogKind, body: &Value) -> Result<(), Error> {
    if kind != CatalogKind::Process {
        return Ok(());
    }
    let registered: Vec<String> = agentgw::AgentGateway::registered_tool_names().into_iter().map(|tool| tool.name).collect();
    match process_stage_problem(body, &registered) {
        Some(problem) => Err(Error::InvalidInput(problem)),
        None => Ok(()),
    }
}

/// A provider that points at a platform-held key must point at one that exists
/// in its own organization: a typo would otherwise surface only when a Job starts.
pub(crate) async fn require_platform_secret(state: &AppState, org_id: Uuid, kind: CatalogKind, body: &Value) -> Result<(), Error> {
    if !matches!(kind, CatalogKind::Provider | CatalogKind::Registry) {
        return Ok(());
    }
    let secret = &body["secret_ref"];
    if secret["store"].as_str() != Some("platform") {
        return Ok(());
    }
    let name = secret["name"].as_str().unwrap_or_default();
    let found: Option<(i32,)> = sqlx::query_as("SELECT version FROM catalog_secret WHERE org_id = $1 AND name = $2")
        .bind(org_id)
        .bind(name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    if found.is_none() {
        return Err(Error::InvalidInput(format!("secret {name} does not exist in this organization: enter the key first")));
    }
    Ok(())
}

/// An assignment reaches only what its organization owns: itself, or one of its
/// repositories; and it names the profile's current version, so it cannot
/// silently point at a version that has been replaced.
async fn check_assignment(state: &AppState, org_id: Uuid, kind: CatalogKind, body: &Value) -> Result<(), Error> {
    if kind != CatalogKind::Assignment {
        return Ok(());
    }
    let scope = &body["scope"];
    let scope_id = scope["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()).unwrap_or_default();
    match scope["kind"].as_str() {
        Some("organization") if scope_id != org_id => {
            return Err(Error::InvalidInput("an assignment can name only its own organization".into()));
        }
        Some("subtree") => {
            let belongs: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM organization scope JOIN organization owner ON owner.id = $1 WHERE scope.id = $2 AND scope.path <@ owner.path)",
            )
            .bind(org_id)
            .bind(scope_id)
            .fetch_one(&state.db_pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
            if !belongs {
                return Err(Error::InvalidInput("the subtree must be this organization or one of its descendants".into()));
            }
        }
        Some("repository") => {
            let owner: Option<(Option<Uuid>,)> = sqlx::query_as("SELECT org_id FROM repository WHERE id = $1")
                .bind(scope_id)
                .fetch_optional(&state.db_pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
            if owner.and_then(|o| o.0) != Some(org_id) {
                return Err(Error::InvalidInput("the repository does not belong to this organization".into()));
            }
        }
        _ => {}
    }
    let profile_id = body["profile_id"].as_str().unwrap_or_default();
    let profiles = state.model_catalog.list(Some(org_id), Some(CatalogKind::Profile)).await?;
    let Some(profile) = profiles.iter().find(|p| p.slug == profile_id) else {
        return Err(Error::InvalidInput(format!("profile {profile_id} does not exist in this organization")));
    };
    if body["profile_version"].as_i64() != Some(i64::from(profile.version)) {
        return Err(Error::InvalidInput(format!("profile {profile_id} is at version {}; an assignment names its current version", profile.version)));
    }
    Ok(())
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
fn assignment_slug(body: &Value) -> String {
    let scope = &body["scope"];
    let kind = scope["kind"].as_str().unwrap_or("scope");
    let id = scope["id"].as_str().unwrap_or_default();
    let raw = format!("{}-v{}-{}-{}-{}", body["profile_id"].as_str().unwrap_or("profile"), body["profile_version"], body["effect"].as_str().unwrap_or("allow"), kind, id.chars().take(8).collect::<String>());
    let mut out = String::new();
    for c in raw.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(63).collect::<String>().trim_end_matches('-').to_owned()
}

// ---- agent images: the registry has the manifest (REQ-ARI-002) --------------

/// Why a registry's credentials cannot be used (the secret is not where or what it must be), or a failure of the platform itself.
pub(crate) enum RegistryCredentialsError {
    Unusable(String),
    Internal(Error),
}

/// The registry's pull credentials, when it has any: a platform secret holding `username:password`, split at the FIRST colon (a password
/// may hold colons). A secret held outside the platform cannot be read here, and an image of such a registry cannot be verified.
pub(crate) async fn registry_credentials_core(state: &AppState, org_id: Uuid, registry: &Value) -> Result<Option<crate::oci_registry::Credentials>, RegistryCredentialsError> {
    let Some(secret) = registry.get("secret_ref") else { return Ok(None) };
    if secret.is_null() {
        return Ok(None);
    }
    if secret.get("store").and_then(Value::as_str) != Some("platform") {
        return Err(RegistryCredentialsError::Unusable("its credentials are held outside the platform, which cannot read them".to_owned()));
    }
    let name = secret.get("name").and_then(Value::as_str).unwrap_or_default();
    let row: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2")
        .bind(org_id)
        .bind(name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| RegistryCredentialsError::Internal(Error::Other(e.to_string())))?;
    let Some((secret_id,)) = row else {
        return Err(RegistryCredentialsError::Unusable(format!("secret {name} does not exist in this organization")));
    };
    let value = state.secret_store.resolve(SecretId::new(secret_id)).await.map_err(|_| RegistryCredentialsError::Unusable(format!("secret {name} could not be read from the SecretStore")))?;
    let text = String::from_utf8(value.as_bytes().to_vec()).map_err(|_| RegistryCredentialsError::Unusable(format!("secret {name} is not text")))?;
    match text.split_once(':') {
        Some((username, password)) if !username.is_empty() => Ok(Some(crate::oci_registry::Credentials { username: username.to_owned(), password: password.to_owned() })),
        _ => Err(RegistryCredentialsError::Unusable(format!("secret {name} must hold username:password"))),
    }
}

/// [`registry_credentials_core`] for the verify and write path: an unusable secret
/// is a named, presentable refusal (`Error::Unprocessable` -- HTTP 422 at the
/// REST boundary), naming the registry.
pub(crate) async fn registry_credentials(state: &AppState, org_id: Uuid, registry_slug: &str, registry: &Value) -> Result<Option<crate::oci_registry::Credentials>, Error> {
    registry_credentials_core(state, org_id, registry).await.map_err(|failure| match failure {
        RegistryCredentialsError::Unusable(why) => Error::Unprocessable(format!("registry {registry_slug}: {why}")),
        RegistryCredentialsError::Internal(error) => error,
    })
}

/// Asks the image's registry whether the manifest at the image's digest exists, and returns the body with `verified_at` and
/// `verified_digest` set by the server (a person cannot type them). The registry's address, state and host are checked before
/// the network is touched; the answer of the registry decides the rest. Nothing is saved here.
pub(crate) async fn verified_image_body(state: &AppState, org_id: Uuid, body: &Value, previous: Option<&Value>) -> Result<Value, Error> {
    let slug = body.get("registry").and_then(Value::as_str).unwrap_or_default();
    let registries = state.model_catalog.list(Some(org_id), Some(CatalogKind::Registry)).await?;
    let registry = registries.iter().find(|entity| entity.slug == slug).ok_or_else(|| Error::InvalidInput(format!("registry {slug} does not exist in this organization")))?;
    let kept = previous.is_some_and(|previous| previous.get("reference") == body.get("reference") && previous.get("registry") == body.get("registry"));
    metadata::model_catalog::check_image_against_registry(body, slug, &registry.body, !kept)?;
    let reference = body.get("reference").and_then(Value::as_str).unwrap_or_default();
    let parsed = crate::oci_registry::parse_reference(reference).ok_or_else(|| Error::InvalidInput(format!("image reference {reference:?} is not <host>/<repository>@sha256:<digest>")))?;
    let credentials = registry_credentials(state, org_id, slug, &registry.body).await?;
    let login = crate::oci_registry::TokenLogin::from_registry_body(&registry.body);
    let access = crate::oci_registry::Access { credentials: credentials.as_ref(), login: login.as_ref() };
    let base_url = registry.body.get("url").and_then(Value::as_str).unwrap_or_default();
    let held = crate::oci_registry::head_manifest(&crate::oci_registry::client(), base_url, &parsed.repository, &parsed.digest, access)
        .await
        .map_err(|e| Error::Unprocessable(e.to_string()))?;
    let mut verified = body.clone();
    if let Some(object) = verified.as_object_mut() {
        object.insert("verified_at".to_owned(), Value::String(chrono::Utc::now().to_rfc3339()));
        object.insert("verified_digest".to_owned(), Value::String(held));
    }
    Ok(verified)
}

// ---- verification before enabling (REQ-MPA-005) -----------------------------

/// JSON Value reads return Null for absent keys.
#[allow(clippy::indexing_slicing)]
pub(crate) async fn provider_body(state: &AppState, org_id: Uuid, deployment: &Value) -> Result<Value, Error> {
    let slug = deployment["provider"].as_str().unwrap_or_default();
    let providers = state.model_catalog.list(Some(org_id), Some(CatalogKind::Provider)).await?;
    providers
        .into_iter()
        .find(|p| p.slug == slug)
        .map(|p| p.body)
        .ok_or_else(|| Error::InvalidInput(format!("provider {slug} does not exist in this organization")))
}

pub(crate) enum Gate {
    /// Nothing to check: not an enabled deployment, or the check already stands.
    Open,
    /// The administrator chose to enable without a passing check.
    Override(String),
}

/// A deployment may be enabled only when its current configuration has passed
/// verification, or an administrator has recorded a decision to accept it.
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
async fn verification_gate(state: &AppState, org_id: Uuid, kind: CatalogKind, previous: Option<&CatalogEntity>, body: &Value, accept: bool) -> Result<Gate, Error> {
    if kind != CatalogKind::Deployment || body["enabled"].as_bool() != Some(true) {
        return Ok(Gate::Open);
    }
    let provider = provider_body(state, org_id, body).await?;
    let hash = metadata::model_catalog::verification_hash(body, &provider);
    // Already enabled and the verified configuration did not change.
    if let Some(prev) = previous
        && prev.body["enabled"].as_bool() == Some(true) {
            let prev_provider = provider_body(state, org_id, &prev.body).await?;
            if metadata::model_catalog::verification_hash(&prev.body, &prev_provider) == hash {
                return Ok(Gate::Open);
            }
        }
    if let Some(prev) = previous {
        let standing: Option<(bool, Option<String>, bool)> = sqlx::query_as("SELECT ok, accepted_by, usage_confirmed FROM catalog_verification WHERE entity_id = $1 AND config_hash = $2")
            .bind(prev.id)
            .bind(&hash)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if let Some((ok, accepted_by, usage_confirmed)) = standing {
            let requires_usage = body.get("token_limit").and_then(Value::as_i64).is_some();
            if (ok || accepted_by.is_some()) && (!requires_usage || usage_confirmed) {
                return Ok(Gate::Open);
            }
        }
    }
    if accept {
        if body.get("token_limit").and_then(Value::as_i64).is_some() {
            return Err(Error::InvalidInput("risk acceptance cannot enable a token quota until model verification confirms complete usage".into()));
        }
        return Ok(Gate::Override(hash));
    }
    Err(Error::InvalidInput(
        "a deployment is enabled only after its configuration has passed verification: verify it (POST /model-catalog/{id}/verify), or accept the risk explicitly".into(),
    ))
}

/// Records the administrator's own-risk decision to enable a deployment whose
/// configuration has not passed verification. Best effort, like the audit
/// trail: the write has committed, this must not fail it.
pub(crate) async fn accept_unverified(state: &AppState, entity: &CatalogEntity, hash: &str, actor: &str, reason: &str) {
    let result = sqlx::query(
        "INSERT INTO catalog_verification (entity_id, config_hash, ok, checks, checked_by, accepted_by, accepted_reason) VALUES ($1, $2, false, '[]'::jsonb, $3, $3, $4) \
         ON CONFLICT (entity_id, config_hash) DO UPDATE SET accepted_by = EXCLUDED.accepted_by, accepted_reason = EXCLUDED.accepted_reason",
    )
    .bind(entity.id)
    .bind(hash)
    .bind(actor)
    .bind(reason)
    .execute(&state.db_pool)
    .await;
    if let Err(error) = result {
        tracing::error!(%error, "failed to record an accepted unverified deployment");
    }
    crate::model_catalog::record(state, entity.org_id, Some(entity), "verification_overridden", actor).await;
}

// ---- the service, as the /mcp composition root hands it to the gateway ------

/// [`create_catalog_entity`] and [`new_catalog_entity_version`] behind
/// [`agentgw::ModelCatalogWriteService`], wired once, in
/// `crate::routes::gateways`, from the state that already owns the catalog.
pub(crate) struct AppStateModelCatalogWrite {
    state: AppState,
}

impl AppStateModelCatalogWrite {
    pub(crate) fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl agentgw::ModelCatalogWriteService for AppStateModelCatalogWrite {
    async fn create_catalog_entity(&self, actor: &str, spec: CatalogCreateSpec) -> Result<CatalogEntity, Error> {
        create_catalog_entity(&self.state, actor, spec).await
    }

    async fn new_catalog_entity_version(&self, actor: &str, current: &CatalogEntity, spec: CatalogVersionSpec) -> Result<CatalogEntity, Error> {
        new_catalog_entity_version(&self.state, actor, current, spec).await
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod profile_identity_tests {
    use super::*;

    #[test]
    fn a_profile_needs_a_display_name_and_purpose() {
        let kind = CatalogKind::Profile;
        let missing = serde_json::json!({});
        assert_eq!(validate_profile_identity(kind, &missing).map_err(crate::model_catalog::error_response).unwrap_err().status(), axum::http::StatusCode::BAD_REQUEST);

        let blank = serde_json::json!({"display_name": "  ", "purpose": "coding"});
        assert_eq!(validate_profile_identity(kind, &blank).map_err(crate::model_catalog::error_response).unwrap_err().status(), axum::http::StatusCode::BAD_REQUEST);

        let valid = serde_json::json!({"display_name": "Code worker", "purpose": "Implement repository tasks"});
        assert!(validate_profile_identity(kind, &valid).is_ok());
    }

    #[test]
    fn non_profile_catalog_entities_do_not_require_profile_metadata() {
        assert!(validate_profile_identity(CatalogKind::Provider, &serde_json::json!({})).is_ok());
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod skill_tool_tests {
    use super::*;
    use serde_json::json;

    fn registered() -> Vec<String> {
        ["semantic_search_specifications", "get_requirement", "find_code_references"].map(str::to_owned).to_vec()
    }

    /// `model-skill-binding` REQ-MSB-003: the tools a model is shown are written the
    /// way the worker matches them (`mcp__<registered name>`). A name that matches
    /// nothing would leave the model without that tool and without any error.
    #[test]
    fn only_registered_tools_written_in_the_workers_form_are_accepted() {
        let ok = json!({"skills": {"max_chars": 4000, "form": "json-call", "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]}});
        assert!(skill_tool_problem(&ok, &registered()).is_none());
        for (label, tools, needle) in [
            ("an unknown tool", json!(["mcp__semantic_search_requirements"]), "mcp__semantic_search_requirements"),
            ("a bare registry name", json!(["get_requirement"]), "get_requirement"),
            ("a duplicate", json!(["mcp__get_requirement", "mcp__get_requirement"]), "twice"),
            ("something that is not a name", json!([5]), "text"),
        ] {
            let body = json!({"skills": {"max_chars": 4000, "form": "json-call", "tools": tools}});
            let problem = skill_tool_problem(&body, &registered()).unwrap_or_else(|| panic!("{label} must be refused"));
            assert!(problem.contains(needle), "{label}: {problem}");
        }
        assert!(skill_tool_problem(&json!({"skills": {"max_chars": 4000, "form": "json-call", "tools": null}}), &registered()).is_none(), "no list is fine");
        assert!(skill_tool_problem(&json!({"skills": null}), &registered()).is_none());
        assert!(skill_tool_problem(&json!({"model_id": "m"}), &registered()).is_none());
    }

    /// agent-coding-iteration REQ-ACI-019: a `platform` stage names a
    /// primitive the controller really has, and a `model` stage's tools are
    /// written the way the worker matches them, the same cross-reference
    /// check `only_registered_tools_written_in_the_workers_form_are_accepted`
    /// above already gives a deployment's `skills.tools`.
    #[test]
    fn process_stages_name_only_primitives_and_tools_the_platform_has() {
        let ok = json!({"stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "plan", "kind": "model", "skills": ["plan-v1"], "tools": ["mcp__find_code_references"]},
        ]});
        assert!(process_stage_problem(&ok, &registered()).is_none());

        let unknown_primitive = json!({"stages": [{"name": "guess", "kind": "platform"}]});
        let problem = process_stage_problem(&unknown_primitive, &registered()).expect("an unknown platform primitive must be refused");
        assert!(problem.contains("guess"), "{problem}");

        let unknown_tool = json!({"stages": [{"name": "plan", "kind": "model", "skills": ["plan-v1"], "tools": ["mcp__no_such_tool"]}]});
        let problem = process_stage_problem(&unknown_tool, &registered()).expect("an unknown tool must be refused");
        assert!(problem.contains("mcp__no_such_tool"), "{problem}");

        let bare_tool = json!({"stages": [{"name": "plan", "kind": "model", "skills": ["plan-v1"], "tools": ["find_code_references"]}]});
        assert!(process_stage_problem(&bare_tool, &registered()).is_some(), "a bare registry name (no mcp__ prefix) is refused");

        assert!(process_stage_problem(&json!({"model_id": "m"}), &registered()).is_none(), "not a process body at all");
        assert!(process_stage_problem(&json!({"stages": [{"name": "plan", "kind": "model", "skills": ["plan-v1"]}]}), &registered()).is_none(), "a model stage without tools is fine");
    }
}
