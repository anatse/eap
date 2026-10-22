//! The worker's own `ModelCallGate` (REQ-ART-001, change `agent-runtime`): the platform's check in front of every model call, as the worker
//! has always made it. `admit` is the server's admission of the request (it records it, reserves its tokens and returns the output cap and
//! the probe deadline), `settle` reports what the call used on the worker's MCP session. In `enforce` the gateway admits and writes the
//! ledger, so both are empty here.
//!
//! The gate speaks the contract's types, but the worker's callers classify an error by its chain (a timeout of the platform, a refusal of the
//! budget), so the error a call really failed with is kept in the gate and handed back by [`PlatformModelGate::recover`].

use super::{admission_denial, truncate, GatewayMode, McpBridge, WorkerConfig};
use adapter_contracts::{async_trait, Error, ModelCallAdmission, ModelCallFailure, ModelCallGate, ModelCallOutcome, ModelCallRequest, Result};
use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};
use std::sync::Mutex;

pub(super) struct PlatformModelGate {
    mcp: McpBridge,
    platform_url: String,
    repository_id: String,
    run_id: String,
    token: String,
    gateway_admits: bool,
    /// The error of the last call that failed, as it arose.
    failed_with: Mutex<Option<anyhow::Error>>,
}

impl PlatformModelGate {
    pub(super) fn new(config: &WorkerConfig, mcp: McpBridge) -> Self {
        Self {
            mcp,
            platform_url: config.platform_url.clone(),
            repository_id: config.repository_id.clone(),
            run_id: config.agent_run_id.clone(),
            token: config.platform_token.clone(),
            gateway_admits: config.gateway_mode == GatewayMode::Enforce,
            failed_with: Mutex::new(None),
        }
    }

    /// The error the gate failed with, whole; `error` itself when the gate kept none.
    pub(super) fn recover(&self, error: Error) -> anyhow::Error {
        self.failed_with.lock().ok().and_then(|mut slot| slot.take()).unwrap_or_else(|| anyhow::Error::new(error))
    }

    fn fail(&self, error: anyhow::Error) -> Error {
        let reported = Error::Other(format!("{error:#}"));
        if let Ok(mut slot) = self.failed_with.lock() {
            *slot = Some(error);
        }
        reported
    }

    async fn admit_request(&self, call: &ModelCallRequest) -> anyhow::Result<ModelCallAdmission> {
        let url = format!("{}/repos/{}/agent-runs/{}/model-requests/admit", self.platform_url, self.repository_id, self.run_id);
        let mut admission_request = json!({ "request_key": call.call_key, "origin": call.origin, "estimated_input_tokens": call.estimated_input_tokens });
        if let Some(deployment_id) = &call.deployment_id {
            admission_request.as_object_mut().context("model admission arguments are not an object")?.insert("deployment_catalog_entity_id".into(), json!(deployment_id));
        }
        let response = self.mcp.client.post(url).basic_auth("git", Some(&self.token)).json(&admission_request).send().await.context("admit managed model request before outbound HTTP")?;
        let status = response.status();
        let body = response.text().await.context("read managed model admission")?;
        if !status.is_success() {
            if let Some(denial) = admission_denial(&body) {
                return Ok(ModelCallAdmission::Denied(denial));
            }
            bail!("managed model admission returned {status}: {}", truncate(&body));
        }
        let admission: Value = serde_json::from_str(&body).context("decode managed model admission")?;
        if admission.get("send_to_model").and_then(Value::as_bool) != Some(true) {
            bail!("managed model request was already admitted; refusing a duplicate paid call");
        }
        Ok(ModelCallAdmission::Allowed {
            max_output_tokens: admission.get("max_output_tokens").and_then(Value::as_u64),
            probe_deadline_seconds: admission.get("probe_deadline_seconds").and_then(Value::as_u64),
        })
    }

    async fn report(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> anyhow::Result<()> {
        let (request_outcome, tokens, receipt) = match &outcome {
            ModelCallOutcome::Completed { usage, receipt } => {
                let known = usage.input_tokens.zip(usage.output_tokens).and_then(|(input, output)| Some((i64::try_from(input).ok()?, i64::try_from(output).ok()?)));
                ("success", known, receipt.clone().unwrap_or(Value::Null))
            }
            ModelCallOutcome::Failed { failure: ModelCallFailure::Transient, .. } => ("transient_failure", None, Value::Null),
            ModelCallOutcome::Failed { failure: ModelCallFailure::Permanent, .. } => ("permanent_failure", None, Value::Null),
        };
        let mut arguments = json!({
            "repo_id": self.repository_id,
            "run_id": self.run_id,
            "request_key": call.call_key,
            "origin": call.origin,
            "request_outcome": request_outcome,
            "provider_usage": receipt,
        });
        if let Some(deployment_id) = &call.deployment_id {
            arguments.as_object_mut().context("usage report arguments are not an object")?.insert("deployment_catalog_entity_id".into(), json!(deployment_id));
        }
        if let Some((input, output)) = tokens {
            let fields = arguments.as_object_mut().context("usage report arguments are not an object")?;
            fields.insert("input_tokens".into(), json!(input));
            fields.insert("output_tokens".into(), json!(output));
        }
        let mut last_error = None;
        for _ in 0..2 {
            match self.mcp.call("mcp__record_agent_run_usage", arguments.clone()).await {
                Ok(_) => return Ok(()),
                Err(error) => last_error = Some(error),
            }
            tokio::task::yield_now().await;
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(anyhow!("usage report was not acknowledged")),
        }
        .context("persist model response usage before the next request")
    }
}

#[async_trait]
impl ModelCallGate for PlatformModelGate {
    async fn admit(&self, call: &ModelCallRequest) -> Result<ModelCallAdmission> {
        if self.gateway_admits {
            return Ok(ModelCallAdmission::Allowed { max_output_tokens: None, probe_deadline_seconds: None });
        }
        self.admit_request(call).await.map_err(|error| self.fail(error))
    }

    async fn settle(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> Result<()> {
        if self.gateway_admits {
            return Ok(());
        }
        self.report(call, outcome).await.map_err(|error| self.fail(error))
    }
}
