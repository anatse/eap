//! The one write path for the model catalog behind the MCP tools
//! (model-catalog-selfservice, REQ-MCS-001).
//!
//! Validation, versioning, the enable gate and the audit trail live once, in
//! the server; the REST handlers and the MCP tools are presenters over them.
//! The direction mirrors `ExternalMcpSecretResolver`: the trait is declared
//! here and implemented by `apps/server` at composition, where the state that
//! owns the catalog already lives -- a tool that keeps its own validation
//! copy is exactly the silent drift REQ-MCS-001 forbids.

use common::Error;
use metadata::{CatalogEntity, CatalogKind};
use serde_json::Value;

/// Named failures for the live provider model listing shared by REST and MCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderModelsError {
    NotFound,
    KeyUnavailable(String),
    ProviderUnavailable,
    ProviderRejectedKey(u16),
    ProviderStatus(u16),
    InvalidResponse,
    Internal,
}

impl ProviderModelsError {
    pub fn message(&self) -> String {
        match self {
            Self::NotFound => "provider was not found in this organization".into(),
            Self::KeyUnavailable(reason) => format!("provider key unavailable: {reason}"),
            Self::ProviderUnavailable => "provider unavailable: the model list endpoint could not be reached".into(),
            Self::ProviderRejectedKey(status) => format!("provider rejected its API key (HTTP {status})"),
            Self::ProviderStatus(status) => format!("provider returned HTTP {status}"),
            Self::InvalidResponse => "provider returned an invalid model list".into(),
            Self::Internal => "could not load provider models".into(),
        }
    }
}

/// The verified credential kind at the presentation boundary. The write
/// service receives it so a future MCP caller cannot silently skip MCS-002.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogActorKind {
    Human,
    Agent,
}

/// Named refusals shared by REST and future MCP write tools.
pub fn agent_catalog_write_refusal(kind: CatalogKind, accept_unverified: bool) -> Option<&'static str> {
    if accept_unverified {
        return Some("agents cannot accept unverified model risk; verify the deployment or ask a person to accept the risk");
    }
    match kind {
        CatalogKind::Provider => Some("agents cannot create or edit model providers; a person must manage provider credentials"),
        CatalogKind::Image => Some("agents cannot create or edit model images; a person must manage image discovery and verification"),
        CatalogKind::Registry => Some("agents cannot create or edit model registries; a person must manage registry access"),
        CatalogKind::McpConnection => Some("agents cannot create or edit MCP connections; a person must manage external connections"),
        _ => None,
    }
}

/// Removes credential material and its opaque source before an entity is
/// returned to an agent. Human REST projections keep their existing shape.
pub fn project_catalog_entity_for_agent(entity: &mut CatalogEntity) {
    let Some(body) = entity.body.as_object_mut() else { return };
    for field in ["credential_ref", "secret_ref", "api_key", "apiKey", "password", "secret", "secret_value", "token"] {
        body.remove(field);
    }
}

/// Everything one creation of a catalog entity needs. `kind`, `slug` and
/// `body` are the caller's words; making them stick (checks, the enable
/// gate, the audit event) is the service's work.
#[derive(Debug, Clone)]
pub struct CatalogCreateSpec {
    pub org_id: uuid::Uuid,
    pub kind: CatalogKind,
    pub slug: String,
    pub body: Value,
    /// Enable a deployment that has not passed its verification, on the
    /// administrator's own responsibility. Recorded, with the reason.
    pub accept_unverified: bool,
    pub reason: Option<String>,
    pub actor_kind: CatalogActorKind,
}

/// Everything appending one version needs. `expected_version` is the CAS
/// base: two writers of the same entity do not silently overwrite each other.
#[derive(Debug, Clone)]
pub struct CatalogVersionSpec {
    pub expected_version: i32,
    pub body: Value,
    pub accept_unverified: bool,
    pub reason: Option<String>,
    pub actor_kind: CatalogActorKind,
}

/// The server's one write path, presented to the catalog tools.
#[async_trait::async_trait]
pub trait ModelCatalogWriteService: Send + Sync {
    /// Fetches the provider's live model list through the same server path as REST.
    async fn list_provider_models(&self, org_id: uuid::Uuid, slug: &str) -> Result<Vec<String>, ProviderModelsError>;
    /// Creates version 1 after the shared validation chain (profile identity,
    /// the platform secret, known skill tools and process stages, the
    /// assignment's own scope) and records the `created` audit event with
    /// `actor` on it.
    async fn create_catalog_entity(&self, actor: &str, spec: CatalogCreateSpec) -> Result<CatalogEntity, Error>;

    /// Appends a version. `current` is the version the caller read before its
    /// authorization check: the CAS base and the gate's `previous` are that
    /// one row, never a second fetch between check and write.
    async fn new_catalog_entity_version(&self, actor: &str, current: &CatalogEntity, spec: CatalogVersionSpec) -> Result<CatalogEntity, Error>;

    /// Runs the same deployment probe and persistence path exposed by REST.
    async fn verify_model_deployment(&self, actor: &str, entity: &CatalogEntity) -> Result<Value, Error>;
}
