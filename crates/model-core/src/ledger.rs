//! The ledger of model requests: what is durably known about every request sent to the model of a deployment (`model-deployment-token-budget`,
//! REQ-PLW-017). The types, the trait and the circuit breaker's answer live here; the Postgres implementation is in `ledger_postgres`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{RepoId, Result};
use uuid::Uuid;

/// One durable usage observation for one outbound request. Partial token counts are retained but marked unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentTokenUsageEvent {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: RepoId,
    pub agent_run_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    /// Provider counters and price evidence, preserving unknown original fields.
    pub provider_usage: Option<serde_json::Value>,
    pub is_unknown: bool,
    pub request_state: String,
    pub request_outcome: String,
    pub reserved_tokens: i64,
    pub estimated_input_tokens: i64,
    pub server_recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewDeploymentTokenUsageEvent {
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: RepoId,
    pub agent_run_id: Uuid,
    pub subject: String,
    pub request_key: String,
    pub origin: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub provider_usage: Option<serde_json::Value>,
    pub request_outcome: String,
}

#[derive(Debug, Clone)]
pub struct NewDeploymentTokenUsageAdmission {
    pub deployment_catalog_entity_id: Uuid,
    pub repo_id: RepoId,
    pub agent_run_id: Uuid,
    pub subject: String,
    pub request_key: String,
    pub origin: String,
    pub estimated_input_tokens: i64,
    pub max_output_tokens: Option<i64>,
}

// Keep the optional-cap fallback explicit; request data must not use unwrap APIs.
#[allow(clippy::manual_unwrap_or, clippy::manual_unwrap_or_default)]
pub(crate) fn output_cap_or_zero(max_output_tokens: Option<i64>) -> i64 {
    match max_output_tokens {
        Some(tokens) => tokens,
        None => 0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DeploymentDiagnosticUsageEvent {
    pub id: Uuid,
    pub deployment_catalog_entity_id: Uuid,
    pub operation_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub request_state: String,
    pub reserved_tokens: i64,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub server_recorded_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct NewDeploymentDiagnosticUsageReservation {
    pub deployment_catalog_entity_id: Uuid,
    pub operation_id: Uuid,
    pub request_key: String,
    pub origin: String,
    pub reserved_tokens: i64,
}

#[derive(Debug, Clone)]
pub struct DeploymentTokenBudgetSnapshot {
    pub now: DateTime<Utc>,
    pub history_started_at: Option<DateTime<Utc>>,
    pub events: Vec<DeploymentTokenUsageEvent>,
    pub diagnostic_events: Vec<DeploymentDiagnosticUsageEvent>,
}

/// How long the probe permit of a half-open breaker lives, and with it the longest the probe request may run: the worker cuts the
/// request off at this deadline and reports a temporary failure. Fixed by the user's choice of 2026-10-15.
pub const PROBE_PERMIT_SECONDS: u64 = 300;

/// What the breaker of a deployment says about one new model request (see [`AgentRunRepository::breaker_gate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakerGate {
    /// No breaker, or a closed one.
    Closed,
    /// The request holds the probe permit: the only one the provider is asked while the breaker is half open.
    Probe { deadline_seconds: u64 },
    /// The breaker is open, or another request holds the permit; nothing is reserved. Until when it refuses.
    Refused { retry_at: DateTime<Utc> },
}

/// The ledger of a deployment's model requests, with the admission and the circuit breaker that guard it. One implementation, on Postgres.
#[async_trait]
pub trait ModelLedger: Send + Sync {
    async fn record_deployment_usage(
        &self,
        event: NewDeploymentTokenUsageEvent,
    ) -> Result<(DeploymentTokenUsageEvent, bool)>;
    /// Read the immutable request receipts of one run, including failed attempts.
    async fn usage_events_for_run(&self, run_id: Uuid) -> Result<Vec<DeploymentTokenUsageEvent>>;
    async fn mark_unreported_model_requests_unknown(&self, run_id: Uuid) -> Result<()>;
    async fn admit_deployment_usage_request(
        &self,
        request: NewDeploymentTokenUsageAdmission,
        token_limit: Option<i64>,
        window_seconds: Option<i64>,
    ) -> Result<Option<(DeploymentTokenUsageEvent, bool)>>;
    async fn admit_diagnostic_usage_request(&self, request: NewDeploymentDiagnosticUsageReservation, token_limit: Option<i64>, window_seconds: Option<i64>) -> Result<bool>;
    async fn record_diagnostic_usage(&self, deployment_id: Uuid, request_key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<DeploymentDiagnosticUsageEvent>;
    async fn deployment_usage_window(
        &self,
        deployment_id: Uuid,
        window_seconds: i64,
    ) -> Result<DeploymentTokenBudgetSnapshot>;
    async fn deployment_usage_history_started_at(&self, deployment_id: Uuid) -> Result<Option<DateTime<Utc>>>;
    /// REQ-PLW-017: what the shared breaker of the deployment says about one new model request, under the per-deployment lock. A
    /// deployment whose current version has no setting, or whose breaker is closed, lets it through. While the breaker is open it
    /// refuses until the cooldown ends. After that exactly one request holds the probe permit (this call issues it, for
    /// `PROBE_PERMIT_SECONDS`, and holds the dispatcher off meanwhile); the others are refused until the permit ends.
    async fn breaker_gate(&self, deployment_id: Uuid, request_key: &str, run_id: Uuid) -> Result<BreakerGate>;
    /// The request that holds the probe permit never reached the model (the budget refused it): the permit goes back.
    async fn release_breaker_probe(&self, deployment_id: Uuid, request_key: &str) -> Result<()>;
}
