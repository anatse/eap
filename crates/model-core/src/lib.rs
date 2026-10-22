//! The core of the Model context (`model-gateway` REQ-MGW-004): the ledger of model requests with its circuit breaker, the decision whether a
//! model request may be sent and what it takes from a deployment's budget. The platform server, the Model Gateway and the agent gateway call the
//! same code, so they cannot decide differently.
//!
//! The estimate of a request's input is always here; everything that reads the database is behind the `admission` feature.

mod estimate;
mod key_source;
mod provider_usage;
pub use estimate::{estimated_input_tokens, estimated_input_tokens_of_body, request_measurements, ESTIMATE_METHOD};
pub use key_source::KeySource;
pub use provider_usage::provider_usage_receipt;

#[cfg(feature = "admission")]
mod admission;
#[cfg(feature = "admission")]
mod budget;
#[cfg(feature = "admission")]
mod diagnostic;
#[cfg(feature = "admission")]
pub mod ledger;
#[cfg(feature = "admission")]
mod ledger_postgres;
#[cfg(all(feature = "admission", test))]
mod ledger_tests;
#[cfg(feature = "admission")]
pub use admission::{admit, AdmissionOutcome, AdmissionRequest, DeploymentSettings};
#[cfg(feature = "admission")]
pub use diagnostic::{admit_diagnostic, DiagnosticAdmission};
#[cfg(feature = "admission")]
pub use budget::{admission_retry_at, deployment_budget_retry_at, deployment_budget_usage, DeploymentBudgetUsage};
#[cfg(feature = "admission")]
pub use ledger::{
    BreakerGate, DeploymentDiagnosticUsageEvent, DeploymentTokenBudgetSnapshot, DeploymentTokenUsageEvent, ModelLedger, NewDeploymentDiagnosticUsageReservation,
    NewDeploymentTokenUsageAdmission, NewDeploymentTokenUsageEvent, PROBE_PERMIT_SECONDS,
};
#[cfg(feature = "admission")]
pub use ledger_postgres::PostgresModelLedger;
