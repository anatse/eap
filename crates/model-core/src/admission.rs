//! The decision whether a model request may be sent (`model-gateway` REQ-MGW-004), and the answer to give for each outcome.
//!
//! One function decides: the size of the request against the whole limit, the circuit breaker of the deployment, and the atomic reservation
//! in the ledger. The platform server and the Model Gateway both call it and both answer from [`AdmissionOutcome::status`] and
//! [`AdmissionOutcome::body`], so a refusal has the same status and code whoever gives it.

use chrono::{DateTime, Utc};
use common::{RepoId, Result};
use crate::ledger::{BreakerGate, DeploymentTokenUsageEvent, ModelLedger, NewDeploymentTokenUsageAdmission};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::budget::admission_retry_at;

/// The limits of a deployment, read from the current version of its catalog body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeploymentSettings {
    pub token_limit: Option<i64>,
    pub window_seconds: Option<i64>,
    pub max_output_tokens: Option<i64>,
}

impl DeploymentSettings {
    pub fn from_body(body: &Value) -> Self {
        Self {
            token_limit: body.get("token_limit").and_then(Value::as_i64),
            window_seconds: body.get("token_window_seconds").and_then(Value::as_i64),
            max_output_tokens: body.get("max_output_tokens").and_then(Value::as_i64),
        }
    }
}

/// One request that asks to be admitted. The run, its owner and its deployment are checked by the caller's authentication; the ledger checks
/// again that they belong together.
#[derive(Debug, Clone)]
pub struct AdmissionRequest {
    pub deployment_id: Uuid,
    pub repo_id: RepoId,
    pub run_id: Uuid,
    pub subject: String,
    pub request_key: String,
    pub origin: String,
    pub estimated_input_tokens: i64,
}

#[derive(Debug, Clone)]
pub enum AdmissionOutcome {
    /// The request has a durable record and a reservation. `created` is `false` when the same `request_key` was admitted before: the answer is
    /// then the record that exists, and the caller must not send the request again.
    Admitted { event: Box<DeploymentTokenUsageEvent>, created: bool, max_output_tokens: Option<i64>, probe_deadline_seconds: Option<u64> },
    /// The reservation is larger than the whole limit: an empty window does not help, so there is no retry time (REQ-PLW-020).
    RequestTooLarge { needed_tokens: u128, token_limit: i64, estimated_input_tokens: i64, max_output_tokens: Option<i64> },
    /// The circuit breaker of the deployment is open (REQ-PLW-017).
    CircuitOpen { retry_at: DateTime<Utc> },
    /// The budget cannot admit the request now; `retry_at` is when it may be asked again (`None`: no event of the window frees room).
    BudgetRefused { retry_at: Option<DateTime<Utc>> },
}

impl AdmissionOutcome {
    /// The HTTP status of the answer.
    pub fn status(&self) -> u16 {
        match self {
            Self::Admitted { created: true, .. } => 201,
            Self::Admitted { created: false, .. } => 200,
            Self::RequestTooLarge { .. } => 422,
            Self::CircuitOpen { .. } | Self::BudgetRefused { .. } => 429,
        }
    }

    /// The JSON body of the answer: the code the worker reads (`token_budget`, `deployment_circuit_open`, `token_request_exceeds_budget`) is part of it.
    pub fn body(&self) -> Value {
        match self {
            Self::Admitted { event, created, max_output_tokens, probe_deadline_seconds } => {
                let mut body = json!({
                    "request_id": event.id,
                    "request_key": event.request_key,
                    "send_to_model": created,
                    "request_state": event.request_state,
                    "reserved_tokens": event.reserved_tokens,
                    "max_output_tokens": max_output_tokens,
                });
                if let (Some(seconds), Some(fields)) = (probe_deadline_seconds, body.as_object_mut()) {
                    fields.insert("probe_deadline_seconds".into(), json!(seconds));
                }
                body
            }
            Self::RequestTooLarge { needed_tokens, token_limit, estimated_input_tokens, max_output_tokens } => json!({
                "code": "token_request_exceeds_budget",
                "message": format!("model request reservation ({needed_tokens} tokens: estimated input {} plus response limit {}) is larger than the whole deployment token limit ({token_limit}); an empty window does not help, so no retry time is given", estimated_input_tokens.max(&0), max_output_tokens.unwrap_or_default().max(0)),
                "retry_at": null,
                "needed_tokens": needed_tokens,
                "token_limit": token_limit,
                "estimated_input_tokens": estimated_input_tokens.max(&0),
                "max_output_tokens": max_output_tokens,
            }),
            Self::CircuitOpen { retry_at } => json!({
                "code": "deployment_circuit_open",
                "message": "the deployment circuit breaker is open after repeated temporary provider failures; new model requests wait for the cooldown or for the probe request to answer",
                "retry_at": retry_at,
            }),
            Self::BudgetRefused { retry_at } => json!({
                "code": "token_budget",
                "message": "deployment token budget cannot admit this model request",
                "retry_at": retry_at,
            }),
        }
    }
}

/// Decides whether `request` may be sent to the model of a deployment with `settings`, and reserves what it will take.
///
/// An open breaker refuses before anything is reserved, with its own code; after the cooldown exactly one request is let through as the probe.
/// A refusal is not a call to the model and leaves no ledger row. The probe permit goes back when the budget refuses or admission fails.
pub async fn admit(ledger: &dyn ModelLedger, settings: &DeploymentSettings, request: AdmissionRequest) -> Result<AdmissionOutcome> {
    let DeploymentSettings { token_limit, window_seconds, max_output_tokens } = *settings;
    // A request whose reservation exceeds the whole limit can never be admitted: refuse it now, without a retry time.
    let needed_tokens = u128::try_from(request.estimated_input_tokens.max(0).saturating_add(max_output_tokens.unwrap_or_default().max(0))).unwrap_or_default();
    if let Some(limit) = token_limit
        && needed_tokens > u128::try_from(limit.max(0)).unwrap_or_default()
    {
        return Ok(AdmissionOutcome::RequestTooLarge { needed_tokens, token_limit: limit, estimated_input_tokens: request.estimated_input_tokens, max_output_tokens });
    }
    let (deployment_id, run_id, request_key) = (request.deployment_id, request.run_id, request.request_key.clone());
    let probe_deadline_seconds = match ledger.breaker_gate(deployment_id, &request_key, run_id).await? {
        BreakerGate::Closed => None,
        BreakerGate::Probe { deadline_seconds } => Some(deadline_seconds),
        BreakerGate::Refused { retry_at } => return Ok(AdmissionOutcome::CircuitOpen { retry_at }),
    };
    // The probe permit is held by a request that never reached the model when the budget refuses it or admission fails: give it back.
    let give_back_probe = || async {
        if probe_deadline_seconds.is_some()
            && let Err(error) = ledger.release_breaker_probe(deployment_id, &request_key).await
        {
            tracing::warn!(%error, %deployment_id, "failed to give the breaker probe permit back");
        }
    };
    let admission = NewDeploymentTokenUsageAdmission {
        deployment_catalog_entity_id: deployment_id,
        repo_id: request.repo_id,
        agent_run_id: run_id,
        subject: request.subject,
        request_key: request.request_key,
        origin: request.origin,
        estimated_input_tokens: request.estimated_input_tokens,
        max_output_tokens,
    };
    match ledger.admit_deployment_usage_request(admission, token_limit, window_seconds).await {
        Ok(Some((event, created))) => Ok(AdmissionOutcome::Admitted { event: Box::new(event), created, max_output_tokens, probe_deadline_seconds }),
        Ok(None) => {
            give_back_probe().await;
            // The refusal says when the budget may admit again, so the worker waits for that instead of guessing.
            let retry_at = match (token_limit, window_seconds, max_output_tokens) {
                (Some(limit), Some(window), Some(output)) => admission_retry_at(ledger, deployment_id, limit, window, output, needed_tokens).await?,
                _ => None,
            };
            Ok(AdmissionOutcome::BudgetRefused { retry_at })
        }
        Err(error) => {
            give_back_probe().await;
            Err(error)
        }
    }
}
