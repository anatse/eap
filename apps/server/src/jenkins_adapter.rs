//! Jenkins implementation of the vendor-neutral DeploymentAdapter contract.
//!
//! Jenkins remains the source of truth for job state. The adapter only sends
//! an idempotent build request, polls Jenkins' queue/build APIs, and resolves
//! the configured credential through the repository-scoped SecretStore for
//! every request. No credential is kept in the adapter or returned in an
//! operation projection.
#![allow(dead_code)]

use adapter_contracts::{DeploymentAdapter, DeploymentCapabilities, DeploymentOperation, DeploymentOperationRef, DeploymentRequest, DeploymentState};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use common::{Error, RepoId, Result, SecretId};
use reqwest::{Client, StatusCode};
use secrets::SecretStore;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

const IDEMPOTENCY_PARAMETER: &str = "PLATFORM_IDEMPOTENCY_KEY";
const CALLBACK_PARAMETER: &str = "PLATFORM_CALLBACK_URL";
const FENCING_PARAMETER: &str = "PLATFORM_FENCING_EPOCH";

#[derive(Clone)]
pub struct JenkinsAdapter {
    client: Client,
    base_url: String,
    job: String,
    username: String,
    secret_store: Arc<dyn SecretStore>,
    db_pool: sqlx::PgPool,
    repo_id: RepoId,
    secret_ref: String,
}

impl JenkinsAdapter {
    // Existing transaction composition keeps scope, version and actor parameters explicit.
    #[allow(clippy::too_many_arguments)]
    pub fn new(client: Client, base_url: String, job: String, username: String, secret_store: Arc<dyn SecretStore>, db_pool: sqlx::PgPool, repo_id: RepoId, secret_ref: String) -> Result<Self> {
        if base_url.trim().is_empty() || job.trim().is_empty() || username.trim().is_empty() || secret_ref.trim().is_empty() {
            return Err(Error::InvalidInput("Jenkins adapter configuration must include base URL, job, username, and secret ref".into()));
        }
        Ok(Self { client, base_url: base_url.trim_end_matches('/').to_owned(), job, username, secret_store, db_pool, repo_id, secret_ref })
    }

    fn job_url(&self, suffix: &str) -> String { format!("{}/job/{}/{}", self.base_url, self.job, suffix.trim_start_matches('/')) }
    fn queue_url(&self, location: &str) -> String { if location.starts_with("http://") || location.starts_with("https://") { location.trim_end_matches('/').to_owned() } else { format!("{}/{}", self.base_url, location.trim_start_matches('/')).trim_end_matches('/').to_owned() } }

    async fn auth_header(&self) -> Result<String> {
        let secret_id: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM deployment_secret_ref WHERE repo_id = $1 AND name = $2").bind(self.repo_id.as_uuid()).bind(&self.secret_ref).fetch_optional(&self.db_pool).await.map_err(|error| Error::Other(format!("failed to resolve Jenkins secret ref: {error}")))?;
        let (secret_id,) = secret_id.ok_or_else(|| Error::NotFound(format!("deployment secret ref {}", self.secret_ref)))?;
        let value = self.secret_store.resolve(SecretId::new(secret_id)).await?;
        let credentials = format!("{}:{}", self.username, String::from_utf8_lossy(value.as_bytes()));
        let encoded = STANDARD.encode(credentials.as_bytes());
        Ok(format!("Basic {encoded}"))
    }

    async fn request(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let header = self.auth_header().await?;
        request.header(reqwest::header::AUTHORIZATION, header).send().await.map_err(|error| Error::Other(format!("Jenkins request failed: {error}")))
    }

    fn operation(reference: DeploymentOperationRef, state: DeploymentState, status_url: Option<String>, logs_url: Option<String>, message: Option<String>) -> DeploymentOperation {
        DeploymentOperation { reference, state, status_url, logs_url, deployed_versions: BTreeMap::new(), message }
    }

    async fn queue_status(&self, reference: DeploymentOperationRef, queue_url: String) -> Result<DeploymentOperation> {
        let response = self.request(self.client.get(format!("{}/api/json", queue_url))).await?;
        if response.status() == StatusCode::NOT_FOUND { return Ok(Self::operation(reference, DeploymentState::Unknown("Jenkins queue item disappeared".into()), Some(queue_url), None, None)); }
        let body: QueueResponse = response.json().await.map_err(|error| Error::Other(format!("invalid Jenkins queue response: {error}")))?;
        if body.cancelled { return Ok(Self::operation(reference, DeploymentState::Cancelled, Some(queue_url), None, body.why)); }
        if let Some(executable) = body.executable {
            let build_reference = DeploymentOperationRef { external_id: executable.url.clone(), idempotency_key: reference.idempotency_key };
            return self.build_status(build_reference, executable.url).await;
        }
        Ok(Self::operation(reference, DeploymentState::Queued, Some(queue_url), None, body.why))
    }

    async fn build_status(&self, reference: DeploymentOperationRef, url: String) -> Result<DeploymentOperation> {
        let response = self.request(self.client.get(format!("{}/api/json", url.trim_end_matches('/')))).await?;
        if response.status() == StatusCode::NOT_FOUND { return Ok(Self::operation(reference, DeploymentState::Unknown("Jenkins build disappeared".into()), Some(url), None, None)); }
        let body: BuildResponse = response.json().await.map_err(|error| Error::Other(format!("invalid Jenkins build response: {error}")))?;
        let state = if body.building { DeploymentState::Running } else { match body.result.as_deref() { Some("SUCCESS") => DeploymentState::Succeeded, Some("ABORTED") => DeploymentState::Cancelled, Some("FAILURE") | Some("UNSTABLE") => DeploymentState::Failed, Some(other) => DeploymentState::Unknown(other.to_owned()), None => DeploymentState::Unknown("Jenkins build has no result".into()) } };
        let actual = actual_versions(&body.actions);
        Ok(DeploymentOperation { reference, state, status_url: Some(url.clone()), logs_url: Some(format!("{}/console", url.trim_end_matches('/'))), deployed_versions: actual, message: body.result })
    }
}

#[async_trait::async_trait]
impl DeploymentAdapter for JenkinsAdapter {
    fn name(&self) -> &str { "jenkins" }
    fn capabilities(&self) -> DeploymentCapabilities { DeploymentCapabilities { cancel: true, callbacks: true, status_lookup_by_idempotency_key: true } }

    async fn trigger(&self, request: DeploymentRequest) -> Result<DeploymentOperation> {
        request.validate()?;
        let mut parameters = request.parameters.clone();
        parameters.insert(IDEMPOTENCY_PARAMETER.into(), request.idempotency_key.clone());
        parameters.insert(FENCING_PARAMETER.into(), request.fencing_epoch.to_string());
        if let Some(callback) = request.callback_url.clone() { parameters.insert(CALLBACK_PARAMETER.into(), callback); }
        let response = self.request(self.client.post(self.job_url("buildWithParameters")).form(&parameters)).await?;
        if response.status() == StatusCode::CONFLICT { return self.status_by_idempotency_key(&request.idempotency_key).await; }
        if !response.status().is_success() { return Err(Error::Other(format!("Jenkins trigger returned {}", response.status()))); }
        let location = response.headers().get(reqwest::header::LOCATION).and_then(|value| value.to_str().ok()).ok_or_else(|| Error::Other("Jenkins trigger response did not contain queue Location".into()))?;
        let reference = DeploymentOperationRef { external_id: self.queue_url(location), idempotency_key: request.idempotency_key };
        Ok(Self::operation(reference, DeploymentState::Queued, Some(self.queue_url(location)), None, None))
    }

    async fn status(&self, operation: &DeploymentOperationRef) -> Result<DeploymentOperation> {
        if operation.external_id.contains("/queue/item/") { self.queue_status(operation.clone(), operation.external_id.clone()).await } else { self.build_status(operation.clone(), operation.external_id.clone()).await }
    }

    async fn status_by_idempotency_key(&self, idempotency_key: &str) -> Result<DeploymentOperation> {
        if idempotency_key.trim().is_empty() { return Err(Error::InvalidInput("Jenkins idempotency key must not be empty".into())); }
        let response = self.request(self.client.get(self.job_url("api/json?tree=builds[number,url,building,result,actions[parameters[name,value]]]")).header(reqwest::header::ACCEPT, "application/json")).await?;
        let body: JobResponse = response.json().await.map_err(|error| Error::Other(format!("invalid Jenkins job response: {error}")))?;
        let build = body.builds.into_iter().find(|build| build.actions.iter().flat_map(|action| action.parameters.iter()).any(|parameter| parameter.name == IDEMPOTENCY_PARAMETER && parameter.value.as_deref() == Some(idempotency_key))).ok_or_else(|| Error::NotFound(format!("Jenkins build with idempotency key {idempotency_key}")))?;
        self.build_status(DeploymentOperationRef { external_id: build.url.clone(), idempotency_key: idempotency_key.to_owned() }, build.url).await
    }

    async fn cancel(&self, operation: &DeploymentOperationRef) -> Result<DeploymentOperation> {
        let response = self.request(self.client.post(format!("{}/stop", operation.external_id.trim_end_matches('/')))).await?;
        if !response.status().is_success() && response.status() != StatusCode::NOT_FOUND { return Err(Error::Other(format!("Jenkins cancel returned {}", response.status()))); }
        self.status(operation).await
    }
}

#[derive(Debug, Deserialize)] struct QueueResponse { #[serde(default)] cancelled: bool, #[serde(default)] why: Option<String>, executable: Option<Executable> }
#[derive(Debug, Deserialize)] struct Executable { url: String }
#[derive(Debug, Deserialize)] struct BuildResponse { #[serde(default)] building: bool, result: Option<String>, #[serde(default)] actions: Vec<Action> }
#[derive(Debug, Deserialize)] struct JobResponse { #[serde(default)] builds: Vec<Build> }
#[derive(Debug, Deserialize)] struct Build { url: String, #[serde(default)] actions: Vec<Action> }
#[derive(Debug, Deserialize)] struct Action { #[serde(default)] parameters: Vec<Parameter> }
#[derive(Debug, Deserialize)] struct Parameter { name: String, value: Option<String> }

/// Jenkins jobs publish observed deployment facts as parameters named
/// `PLATFORM_DEPLOYED_<KEY>`.  This keeps the adapter vendor-neutral: a job
/// that cannot report the actual deployed versions produces an empty map and
/// the verifier must remain `unknown`, never green.
///
/// Observed on a real Jenkins (2026-10-02, `demo/jenkins/dev-deploy-live.xml`): the job must also *declare* a
/// parameter of that name. A value added to the build without a declaration is not shown by the build's API, so a
/// job that forgets the declaration reads as one that reports nothing, and the verdict stays `unknown`. The declared
/// parameter appears with an empty value as well; that one is not a version and is skipped.
fn actual_versions(actions: &[Action]) -> BTreeMap<String, String> {
    actions.iter().flat_map(|action| action.parameters.iter()).filter_map(|parameter| {
        let key = parameter.name.strip_prefix("PLATFORM_DEPLOYED_")?.to_ascii_lowercase();
        let value = parameter.value.clone()?.trim().to_owned();
        (!key.is_empty() && !value.is_empty()).then_some((key, value))
    }).collect()
}
