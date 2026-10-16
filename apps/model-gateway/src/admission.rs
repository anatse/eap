//! The gateway's admission of a call: the decision is `model-core`'s, the same function the platform server answers from (REQ-MGW-004).
//!
//! The module is task 3.1's consumer of the core. The call handler does not use it yet: putting admission on the path of a call is task 3.2.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use common::{Error, RepoId, Result};
use metadata::{AgentRunRepository, CatalogEntity};
use model_core::{admit, estimated_input_tokens_of_body, AdmissionOutcome, AdmissionRequest, DeploymentSettings};
use uuid::Uuid;

/// The run a call belongs to, as its grant and the platform's record of the run establish it.
#[derive(Debug, Clone)]
pub struct CallingRun {
    pub run_id: Uuid,
    pub repo_id: RepoId,
    pub subject: String,
}

/// Decides whether the call with `body` may go to the provider of `deployment`, and reserves what it will take. The estimate of the input is
/// read from the bytes of the call with the function the worker uses.
pub async fn admit_call(
    runs: &dyn AgentRunRepository,
    deployment: &CatalogEntity,
    run: &CallingRun,
    request_key: &str,
    origin: &str,
    body: &[u8],
) -> Result<AdmissionOutcome> {
    let estimate = estimated_input_tokens_of_body(body).map_err(|error| Error::InvalidInput(format!("the request body is not JSON: {error}")))?;
    admit(
        runs,
        &DeploymentSettings::from_body(&deployment.body),
        AdmissionRequest {
            deployment_id: deployment.id,
            repo_id: run.repo_id,
            run_id: run.run_id,
            subject: run.subject.clone(),
            request_key: request_key.to_owned(),
            origin: origin.to_owned(),
            estimated_input_tokens: i64::try_from(estimate).unwrap_or(i64::MAX),
        },
    )
    .await
}

/// The answer for an outcome: the status and the body the server gives for the same outcome.
pub fn outcome_response(outcome: &AdmissionOutcome) -> Response {
    (StatusCode::from_u16(outcome.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), axum::Json(outcome.body())).into_response()
}
