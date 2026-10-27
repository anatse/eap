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
}

/// Everything appending one version needs. `expected_version` is the CAS
/// base: two writers of the same entity do not silently overwrite each other.
#[derive(Debug, Clone)]
pub struct CatalogVersionSpec {
    pub expected_version: i32,
    pub body: Value,
    pub accept_unverified: bool,
    pub reason: Option<String>,
}

/// The server's one write path, presented to the catalog tools.
#[async_trait::async_trait]
pub trait ModelCatalogWriteService: Send + Sync {
    /// Creates version 1 after the shared validation chain (profile identity,
    /// the platform secret, known skill tools and process stages, the
    /// assignment's own scope) and records the `created` audit event with
    /// `actor` on it.
    async fn create_catalog_entity(&self, actor: &str, spec: CatalogCreateSpec) -> Result<CatalogEntity, Error>;

    /// Appends a version. `current` is the version the caller read before its
    /// authorization check: the CAS base and the gate's `previous` are that
    /// one row, never a second fetch between check and write.
    async fn new_catalog_entity_version(&self, actor: &str, current: &CatalogEntity, spec: CatalogVersionSpec) -> Result<CatalogEntity, Error>;
}
