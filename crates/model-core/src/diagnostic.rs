//! The decision whether a diagnostic model request (a model verification or a proposal or coding probe) may be sent (`model-gateway` REQ-MGW-009).
//!
//! A diagnostic belongs to no run: it is named by the operation that makes it, and its reservation lives in the diagnostic ledger of the
//! deployment next to the managed requests, so both share one quota. The platform server and the Model Gateway both call [`admit_diagnostic`]
//! and answer from [`DiagnosticAdmission`], so a refusal has the same code and words whoever gives it.

use common::Result;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::admission::DeploymentSettings;
use crate::budget::deployment_budget_usage;
use crate::ledger::{ModelLedger, NewDeploymentDiagnosticUsageReservation};

/// What the budget of a deployment says to one diagnostic request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticAdmission {
    /// The request may be sent; its usage is reported under this key afterwards.
    Admitted { request_key: String },
    /// The request needs more than the whole limit: waiting for a new window does not help.
    TooLarge { detail: String },
    /// The window is busy now.
    Busy { detail: String },
}

impl DiagnosticAdmission {
    /// The code a refusal carries: `request_too_large` or `token_budget`.
    pub fn refusal_code(&self) -> Option<&'static str> {
        match self {
            Self::Admitted { .. } => None,
            Self::TooLarge { .. } => Some("request_too_large"),
            Self::Busy { .. } => Some("token_budget"),
        }
    }

    /// The status of a refusal: 422 when no window can ever take the request, 429 when the window is busy.
    pub fn refusal_status(&self) -> Option<u16> {
        match self {
            Self::Admitted { .. } => None,
            Self::TooLarge { .. } => Some(422),
            Self::Busy { .. } => Some(429),
        }
    }

    /// The JSON body of a refusal: the code and the words the administrator reads.
    pub fn refusal_body(&self) -> Option<Value> {
        let (Self::TooLarge { detail } | Self::Busy { detail }) = self else { return None };
        Some(json!({ "code": self.refusal_code(), "message": detail }))
    }
}

/// Reserves `reserved_tokens` (the estimate of the input plus the response limit) for one diagnostic request of `operation_id`.
pub async fn admit_diagnostic(
    ledger: &dyn ModelLedger,
    settings: &DeploymentSettings,
    deployment_id: Uuid,
    operation_id: Uuid,
    origin: &str,
    reserved_tokens: i64,
) -> Result<DiagnosticAdmission> {
    // REQ-PLW-020: a request larger than the whole limit never fits, so it is refused as such: no model call, no wait.
    if let Some(limit) = settings.token_limit.filter(|limit| reserved_tokens > *limit) {
        return Ok(DiagnosticAdmission::TooLarge {
            detail: format!("the request needs {reserved_tokens} tokens (input estimate plus response limit), more than the whole deployment token limit of {limit}; waiting for a new window does not help"),
        });
    }
    let request_key = Uuid::new_v4().to_string();
    let admitted = ledger.admit_diagnostic_usage_request(NewDeploymentDiagnosticUsageReservation {
        deployment_catalog_entity_id: deployment_id,
        operation_id,
        request_key: request_key.clone(),
        origin: origin.to_owned(),
        reserved_tokens,
    }, settings.token_limit, settings.window_seconds).await?;
    if admitted {
        return Ok(DiagnosticAdmission::Admitted { request_key });
    }
    // REQ-PLW-021: the window is busy. The refusal names the reserve and what is left, or says there is no estimate.
    let remaining = match (settings.token_limit, settings.window_seconds) {
        (Some(limit), Some(window_seconds)) => ledger.deployment_usage_window(deployment_id, window_seconds).await.ok().map(|snapshot| {
            let usage = deployment_budget_usage(&snapshot, 0);
            (limit, (limit.max(0) as u128).saturating_sub(usage.used.saturating_add(usage.reserved)), usage.unknown)
        }),
        _ => None,
    };
    let detail = match remaining {
        Some((limit, left, 0)) => format!("the request needs {reserved_tokens} tokens; the deployment token window has {left} of {limit} left"),
        Some((limit, left, unknown)) => format!("the request needs {reserved_tokens} tokens; the deployment token window has at most {left} of {limit} left and {unknown} request(s) in it have unknown usage"),
        None => format!("the request needs {reserved_tokens} tokens; the window remainder could not be estimated"),
    };
    Ok(DiagnosticAdmission::Busy { detail })
}
