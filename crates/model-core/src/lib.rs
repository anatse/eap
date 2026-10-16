//! The core of the Model context (`model-gateway` REQ-MGW-004): what decides whether a model request may be sent and what it takes from a
//! deployment's budget. The platform server and the Model Gateway call the same code, so they cannot decide differently.
//!
//! The estimate of a request's input is always here; the budget and the admission decision are behind the `admission` feature.

mod estimate;
pub use estimate::{estimated_input_tokens, estimated_input_tokens_of_body, request_measurements, ESTIMATE_METHOD};

#[cfg(feature = "admission")]
mod admission;
#[cfg(feature = "admission")]
mod budget;
#[cfg(feature = "admission")]
pub use admission::{admit, AdmissionOutcome, AdmissionRequest, DeploymentSettings};
#[cfg(feature = "admission")]
pub use budget::{admission_retry_at, deployment_budget_retry_at, deployment_budget_usage, DeploymentBudgetUsage};
