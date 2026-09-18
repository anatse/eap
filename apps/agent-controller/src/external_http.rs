//! Real HTTP boundary for externally-owned side effects.
use agent_controller_core::ReconcileResult;
use reqwest::Client;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalHttpFault { None, BeforeSideEffect, AfterSideEffect }
#[derive(Clone, Debug)]
pub struct ExternalHttpAdapter { http: Client, endpoint: String, fault: ExternalHttpFault }
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExternalHttpSubmission { pub operation_id: String, pub dedup_key: String, pub params_digest: String }
#[derive(Clone, Debug, Deserialize)]
pub struct ExternalHttpResponse { pub external_job_id: String, pub provenance: String }
impl ExternalHttpAdapter {
    pub fn new(endpoint: impl Into<String>, fault: ExternalHttpFault) -> anyhow::Result<Self> { Ok(Self { http: Client::builder().build()?, endpoint: endpoint.into(), fault }) }
    pub async fn submit(&self, request: &ExternalHttpSubmission) -> anyhow::Result<ExternalHttpResponse> {
        if self.fault == ExternalHttpFault::BeforeSideEffect { anyhow::bail!("fault injected before external side effect"); }
        let response = self.http.post(&self.endpoint).json(request).send().await?;
        if self.fault == ExternalHttpFault::AfterSideEffect { anyhow::bail!("fault injected after external side effect; outcome is unknown"); }
        let status = response.status();
        if !status.is_success() { anyhow::bail!("external action returned HTTP {status}"); }
        Ok(response.json().await?)
    }
    /// Reconcile after a lost response; callers retain the original dedup key.
    pub async fn reconcile(&self, operation_id: &str, dedup_key: &str) -> anyhow::Result<ReconcileResult> {
        let url = format!("{}?operation_id={operation_id}&dedup_key={dedup_key}", self.endpoint);
        let response = match self.http.get(url).send().await {
            Ok(response) => response,
            Err(error) => return Ok(ReconcileResult::Unavailable(error.to_string())),
        };
        if response.status() == reqwest::StatusCode::NOT_FOUND { return Ok(ReconcileResult::NotFound); }
        let status = response.status();
        if !status.is_success() { return Ok(ReconcileResult::Unknown(format!("reconcile returned HTTP {status}"))); }
        let result: ExternalHttpResponse = match response.json().await {
            Ok(result) => result,
            Err(error) => return Ok(ReconcileResult::Unavailable(error.to_string())),
        };
        Ok(ReconcileResult::Confirmed { external_job_id: result.external_job_id, provenance: result.provenance })
    }
}
