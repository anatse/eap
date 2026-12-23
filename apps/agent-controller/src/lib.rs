#![cfg(feature = "controller")]

//! Runtime boundary for the optional managed-agent controller process.

mod catalog_sync;
pub use catalog_sync::{CatalogHandle, CatalogSource, CatalogStatus};
mod external_http;
pub use external_http::{ExternalHttpAdapter, ExternalHttpFault, ExternalHttpResponse, ExternalHttpSubmission};
mod jenkins_adapter;
mod job_outcome;
pub use jenkins_adapter::JenkinsAgentExecutionAdapter;

use agent_controller_core::ControllerConfig;
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::get, Router};
use futures_util::StreamExt;
use kube::api::{Api, ApiResource, DeleteParams, DynamicObject, ListParams, PostParams};
use kube::{Client, ResourceExt};
use rdbroker::ClientConfig;
use rdbroker::consumer::{Consumer, StreamConsumer};
use rdbroker::message::Message;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;
use agent_controller_core::start_diagnostics::{StartDiagnosticCode, StartDiagnosticRequest};

#[derive(Debug)]
struct StartFailure(StartDiagnosticCode);
impl std::fmt::Display for StartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "managed startup: {:?}", self.0) }
}
impl std::error::Error for StartFailure {}

#[derive(Debug)]
struct CreatedRunFailure(String);
impl std::fmt::Display for CreatedRunFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "managed startup stopped after creating run {}", self.0) }
}
impl std::error::Error for CreatedRunFailure {}

/// What a failed managed startup is reported with, in the log and in the managed intent: the whole cause chain. `to_string` shows the
/// outermost context only, so a refusal of the platform arrived as a bare `managed startup: PullSecretFailed` and the cause (an HTTP 403 for
/// the controller's own token) was found by reading the code.
fn startup_failure_text(error: &anyhow::Error) -> String {
    format!("{error:#}")
}

fn start_failure_code(error: &anyhow::Error, fallback: StartDiagnosticCode) -> StartDiagnosticCode {
    if let Some(failure) = error.downcast_ref::<StartFailure>() { failure.0 }
    else if error.downcast_ref::<BudgetUnavailable>().is_some() { StartDiagnosticCode::ProviderLimit }
    else if error.downcast_ref::<ProfileAtCapacity>().is_some() { StartDiagnosticCode::CapacityWait }
    else if error.downcast_ref::<ClaimConflict>().is_some() { StartDiagnosticCode::ClaimConflict }
    else if error.downcast_ref::<GrantLostAfterRestart>().is_some() { StartDiagnosticCode::GrantLost }
    else { fallback }
}

#[derive(Clone, Copy)]
struct DiagnosticTarget<'a> {
    repo: &'a str,
    task: &'a str,
    operation: &'a str,
    run: Option<&'a str>,
}
impl<'a> DiagnosticTarget<'a> {
    fn plan(plan: &'a agent_controller_core::DispatchPlan) -> Self {
        Self { repo: &plan.repo_id, task: &plan.task_id, operation: &plan.operation_key, run: None }
    }
    fn intent(intent: &'a ManagedJobIntent) -> Self {
        Self { repo: &intent.repo_id, task: &intent.task_id, operation: &intent.operation_key, run: intent.run_id.as_deref() }
    }
    fn retry(retry: &'a ManagedJobRetry) -> Self {
        Self { repo: &retry.repo_id, task: &retry.task_id, operation: &retry.operation_key, run: Some(&retry.child_run_id) }
    }
    fn with_run(self, run: &'a str) -> Self { Self { run: Some(run), ..self } }
    async fn report(self, client: &PlatformTaskClient, code: StartDiagnosticCode) {
        // A diagnostic outage (including an old server's 404) must not change dispatch ownership or outcome.
        if let Err(error) = client.record_start_diagnostic(self, code).await {
            tracing::warn!(repo_id = self.repo, task_id = self.task, operation_key = self.operation, ?code, %error, "managed startup diagnostic could not be persisted");
        }
    }
    async fn checked<T>(self, client: &PlatformTaskClient, result: anyhow::Result<T>, fallback: StartDiagnosticCode) -> anyhow::Result<T> {
        if let Err(error) = &result { self.report_error(client, error, fallback).await; }
        result
    }
    async fn report_error(self, client: &PlatformTaskClient, error: &anyhow::Error, fallback: StartDiagnosticCode) {
        let run = error.downcast_ref::<CreatedRunFailure>().map(|failure| failure.0.as_str()).or(self.run);
        DiagnosticTarget { repo: self.repo, task: self.task, operation: self.operation, run }
            .report(client, start_failure_code(error, fallback)).await;
    }
}

/// Configuration loaded by the controller process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeConfig {
    pub controller: ControllerConfig,
    pub reconcile_interval: Duration,
    pub profile_catalog: Option<agent_controller_core::DispatchCatalog>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControllerState {
    Idle,
    Running,
    Waiting,
    Throttled,
    Unhealthy,
}

#[derive(Debug, Default)]
pub struct ControllerMetrics {
    ready: AtomicBool,
    state: AtomicU64,
    events: AtomicU64,
    plans: AtomicU64,
    claims: AtomicU64,
    blocked: AtomicU64,
    redeliveries: AtomicU64,
    /// The catalog in use, and how it got here (`model-provider-admin` 3.1).
    catalog: Arc<CatalogHandle>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetricsSnapshot {
    pub state: ControllerState,
    pub events: u64,
    pub plans: u64,
    pub claims: u64,
    pub blocked: u64,
    pub redeliveries: u64,
}

impl ControllerMetrics {
    fn set_ready(&self, ready: bool) { self.ready.store(ready, Ordering::Relaxed); }
    fn ready(&self) -> bool { self.ready.load(Ordering::Relaxed) }
    fn set_state(&self, state: ControllerState) {
        self.state.store(state as u64, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            state: match self.state.load(Ordering::Relaxed) {
                1 => ControllerState::Running,
                2 => ControllerState::Waiting,
                3 => ControllerState::Throttled,
                4 => ControllerState::Unhealthy,
                _ => ControllerState::Idle,
            },
            events: self.events.load(Ordering::Relaxed),
            plans: self.plans.load(Ordering::Relaxed),
            claims: self.claims.load(Ordering::Relaxed),
            blocked: self.blocked.load(Ordering::Relaxed),
            redeliveries: self.redeliveries.load(Ordering::Relaxed),
        }
    }

    fn event(&self) {
        self.events.fetch_add(1, Ordering::Relaxed);
    }
    fn plan(&self) {
        self.plans.fetch_add(1, Ordering::Relaxed);
    }
    fn claim(&self) {
        self.claims.fetch_add(1, Ordering::Relaxed);
    }
    fn blocked(&self) {
        self.blocked.fetch_add(1, Ordering::Relaxed);
    }
    fn redelivery(&self) {
        self.redeliveries.fetch_add(1, Ordering::Relaxed);
    }
}

fn prometheus_metrics(metrics: &ControllerMetrics) -> String {
    let snapshot = metrics.snapshot();
    let mut body = format!("# TYPE agent_controller_ready gauge\nagent_controller_ready {}\n# TYPE agent_controller_state gauge\n", u8::from(metrics.ready()));
    for (name, state) in [("idle", ControllerState::Idle), ("running", ControllerState::Running), ("waiting", ControllerState::Waiting), ("throttled", ControllerState::Throttled), ("unhealthy", ControllerState::Unhealthy)] {
        body.push_str(&format!("agent_controller_state{{state=\"{name}\"}} {}\n", u8::from(snapshot.state == state)));
    }
    let catalog = metrics.catalog.status();
    body.push_str("# TYPE agent_controller_catalog_source gauge\n");
    for source in [CatalogSource::Env, CatalogSource::Platform, CatalogSource::LastGood] {
        body.push_str(&format!("agent_controller_catalog_source{{source=\"{}\"}} {}\n", source.as_str(), u8::from(catalog.source == source)));
    }
    body.push_str(&format!("# TYPE agent_controller_catalog_sync_ok gauge\nagent_controller_catalog_sync_ok {}\n", u8::from(catalog.error.is_none())));
    if let Some(age) = catalog.age {
        body.push_str(&format!("# TYPE agent_controller_catalog_age_seconds gauge\nagent_controller_catalog_age_seconds {}\n", age.as_secs()));
    }
    for (name, value) in [("events", snapshot.events), ("plans", snapshot.plans), ("claims", snapshot.claims), ("blocked", snapshot.blocked), ("redeliveries", snapshot.redeliveries)] {
        body.push_str(&format!("# TYPE agent_controller_{name}_total counter\nagent_controller_{name}_total {value}\n"));
    }
    body
}

async fn controller_healthz(State(metrics): State<Arc<ControllerMetrics>>) -> impl IntoResponse {
    if metrics.ready() { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }
}

async fn controller_metrics(State(metrics): State<Arc<ControllerMetrics>>) -> impl IntoResponse {
    ([("content-type", "text/plain; version=0.0.4; charset=utf-8")], prometheus_metrics(&metrics))
}

async fn start_observability_server(metrics: Arc<ControllerMetrics>) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    let address = std::env::var("APP_AGENT_CONTROLLER_METRICS_ADDR").unwrap_or_else(|_| "0.0.0.0:9090".into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    let app = Router::new().route("/healthz", get(controller_healthz)).route("/metrics", get(controller_metrics)).with_state(metrics);
    Ok(tokio::spawn(async move { let _ = axum::serve(listener, app).await; }))
}

/// The platform refused to reserve an intent because the profile already runs as
/// many Jobs as it may (`409 ... at capacity`). It is a "not yet", not a failure:
/// the slot frees when a running Job ends.
#[derive(Debug)]
pub struct ProfileAtCapacity;

impl std::fmt::Display for ProfileAtCapacity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the profile is at capacity")
    }
}

impl std::error::Error for ProfileAtCapacity {}

/// Another executor had already taken the task, so this controller's dispatch of it
/// is over (`claim_conflict`). It is not a "not yet": retrying only creates another
/// cancelled Agent Run every cycle.
#[derive(Debug)]
pub struct ClaimConflict;

impl std::fmt::Display for ClaimConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the task is already claimed by another executor")
    }
}

impl std::error::Error for ClaimConflict {}

/// Ends the dispatch intent of a task somebody else claimed first, so it is neither
/// retried every cycle nor counted against the profile's capacity. `true` when the
/// error was a claim conflict (handled); any other error is left to the caller.
async fn block_intent_on_claim_conflict(client: &PlatformTaskClient, repo_id: &str, intent_id: &str, error: &anyhow::Error) -> bool {
    if error.downcast_ref::<ClaimConflict>().is_none() {
        return false;
    }
    let reason = "the task was claimed by another executor before this controller could claim it (claim_conflict)";
    if let Err(update_error) = client.update_managed_intent(repo_id, intent_id, "blocked", None, Some(reason)).await {
        tracing::warn!(%intent_id, %update_error, "could not end the intent of a task claimed by another executor");
    }
    true
}

async fn leave_intent_pending_after_dispatch_error(
    client: &PlatformTaskClient,
    repo_id: &str,
    intent_id: &str,
    error: &anyhow::Error,
) {
    let reason = error.to_string();
    if let Err(update_error) = client.update_managed_intent(repo_id, intent_id, "pending", None, Some(&reason)).await {
        tracing::warn!(%intent_id, %update_error, %error, "could not preserve the pending managed intent after dispatch failure");
    }
}

/// Retries `attempt` while it fails with [`ProfileAtCapacity`], every `interval`, for
/// at most `max_wait`. Any other failure returns at once, and so does the last
/// capacity failure once the bound is reached, so the caller still knows why. The
/// bound is what keeps this from being an unbounded queue.
pub async fn wait_for_capacity<T, F, Fut>(mut attempt: F, interval: Duration, max_wait: Duration) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let mut waited = Duration::ZERO;
    loop {
        match attempt().await {
            Err(error) if error.downcast_ref::<ProfileAtCapacity>().is_some() && waited + interval <= max_wait => {
                tokio::time::sleep(interval).await;
                waited += interval;
            }
            other => return other,
        }
    }
}

/// How long a dispatch of this role waits for a free slot. Only explore waits: a
/// question is asked by a person who is looking at the page, and its Job lasts
/// seconds. Coding dispatch is left exactly as it was. `0` switches the wait off.
fn capacity_wait_for(role: agent_controller_core::ProfileRole, env: &dyn Fn(&str) -> Option<String>) -> Duration {
    if role != agent_controller_core::ProfileRole::Explore {
        return Duration::ZERO;
    }
    let seconds = env("APP_AGENT_CONTROLLER_EXPLORE_CAPACITY_WAIT_SECS").and_then(|v| v.parse::<u64>().ok()).unwrap_or(120);
    Duration::from_secs(seconds)
}

/// How long a finished Job (and its Pod) is kept.
/// Three days by default: long enough to read why a run failed, short enough that
/// finished Pods do not pile up. `APP_AGENT_CONTROLLER_JOB_TTL_SECS=0` keeps them.
fn job_ttl_from_env(env: &dyn Fn(&str) -> Option<String>) -> Option<u64> {
    const DEFAULT_SECS: u64 = 3 * 24 * 60 * 60;
    match env("APP_AGENT_CONTROLLER_JOB_TTL_SECS").and_then(|v| v.parse::<u64>().ok()) {
        Some(0) => None,
        Some(seconds) => Some(seconds),
        None => Some(DEFAULT_SECS),
    }
}

/// The only queue mutation a controller may request. The server remains the
/// owner of the atomic CAS and returns conflict when another worker won.
#[derive(Clone, Debug)]
pub struct PlatformTaskClient {
    http: reqwest::Client,
    base_url: String,
    bearer_token: String,
    intent_leases: Arc<Mutex<std::collections::HashMap<String, ManagedJobIntent>>>,
}

#[derive(Debug, Deserialize)]
pub struct ClaimedTask {
    pub id: String,
    pub status: String,
    pub claimed_by: Option<String>,
    pub repository_change_id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub skill_tags: Vec<String>,
    #[serde(default)]
    pub resolved_skillsets: Option<serde_json::Value>,
    #[serde(default)]
    pub review_instructions: Option<String>,
    /// SDEL L1: task-specific hold. An older platform omits the field; that default keeps its behavior.
    #[serde(default = "execution_release_released")]
    pub execution_release: String,
    /// SDEL L1: the containing change's hold. Effective release requires both fields released.
    #[serde(default = "execution_release_released")]
    pub change_execution_release: String,
}

fn execution_release_released() -> String {
    "released".to_owned()
}

#[derive(Clone, Debug)]
struct ManagedWorkerConfig {
    platform_url: String,
    repository_url: String,
    base_ref: String,
    /// The ref a published artifact targets when it differs from the ref the
    /// worker clones: a checkpoint continuation clones its restored branch but
    /// publishes onto the interrupted run's original base.
    publish_base_ref: String,
    review_fix: Option<agent_controller_core::ReviewFixCheckout>,
    review_fix_expected: bool,
    model_url: String,
    model_id: String,
    model_tool_call_mode: String,
    /// Seconds of silence from the provider after which the worker gives a model request up: the deployment's own setting.
    model_request_timeout_seconds: u64,
    max_model_rounds: u32,
    max_tool_calls: u32,
    model_secret_name: String,
    model_secret_key: String,
    task_prompt: String,
    check_command: String,
    /// REQ-MAR-015: the fixed compile check of the coding loop (`APP_WORKER_COMPILE_CHECK_COMMAND`);
    /// raw like `check_command`, parsed by the worker, optional the same way.
    compile_check_command: String,
    allowed_commands: String,
    command_timeout_seconds: String,
    /// `APP_WORKER_COMMAND_HARD_CAP_SECONDS`: the longest a command may run, however busy it is. None: the worker's own default (an hour).
    command_hard_cap_seconds: Option<String>,
    tls_insecure: String,
    worker_mode: String,
    /// Serialized profile selected from the immutable ModelDeployment entry.
    /// None deliberately means that the worker receives no skills variable.
    skills: Option<String>,
    /// Immutable catalog content selected by the active product-process stage.
    stage_skillsets: Option<String>,
    /// Profile instructions are a separate system-prompt input for reviewer runs.
    review_instructions: String,
    /// Character budget for conversation history, from the deployment's
    /// `history` profile. None: the worker receives no history variable.
    history_max_chars: Option<usize>,
    /// The deployment's `masking` profile as JSON (`harness-token-economy`, REQ-HTE-001). None: the
    /// worker receives no variable and uses the default window.
    masking: Option<String>,
    /// The deployment's `input_budget` profile as JSON (`managed-agent-operability`, REQ-MAR-006). None: the
    /// worker receives no variable and uses the default marks.
    input_budget: Option<String>,
    /// The deployment's `command_output` profile as JSON (`harness-token-economy`, REQ-HTE-005). None: the worker receives no variable and
    /// uses the default limit.
    command_output: Option<String>,
    /// ACI28 path B: the image the platform runs a task's declared checks in
    /// (`APP_WORKER_VALIDATION_IMAGE`). None: the worker receives no variable.
    validation_image: Option<String>,
    /// ACI28 path A: how the worker runs the evidence test the attempt names
    /// (`APP_WORKER_EVIDENCE_TEST_COMMAND`). None: the worker's own default.
    evidence_test_command: Option<String>,
    /// REQ-ACI-018: the process definition the run walks (`AGENT_WORKER_PROCESS`, JSON). None: the
    /// worker receives no variable and walks its built-in default.
    process: Option<String>,
    /// REQ-ACI-016: the advisor deployment's settings, put into the worker's environment. None: no advisor.
    advisor: Option<AdvisorSettings>,
    deployment_trace: Option<String>,
    gateway_url: Option<String>,
    /// The run's pinned gateway mode (`shadow` or `enforce`) once `configure_worker_gateway` routed it; the worker needs it to know
    /// whether the gateway or itself admits and reports each model request. `None`: the direct path.
    gateway_mode: Option<String>,
}

/// Legacy fallbacks for a profile that names no budget. Profiles are required
/// to name both, so these only cover old catalog rows; an operator can still
/// change them without a rebuild.
fn profile_default_max_model_rounds() -> u32 {
    std::env::var("APP_WORKER_DEFAULT_MAX_MODEL_ROUNDS").ok().and_then(|value| value.trim().parse().ok()).unwrap_or(32)
}
fn profile_default_max_tool_calls() -> u32 {
    std::env::var("APP_WORKER_DEFAULT_MAX_TOOL_CALLS").ok().and_then(|value| value.trim().parse().ok()).unwrap_or(256)
}

impl AdvisorSettings {
    /// Where the worker reads the advisor's key: from the run Secret, under its own entry, when the key lives
    /// in the platform SecretStore (the controller puts it there); from the deployment's Kubernetes Secret
    /// otherwise. Either way it is never the executor's entry.
    fn for_deployment(advisor: &agent_controller_core::ModelDeployment, run_secret: &str, kubernetes_key: &str) -> anyhow::Result<Self> {
        let (secret_name, secret_key) = match advisor.credential_ref.store.as_str() {
            "platform" => (run_secret.to_owned(), "token".to_owned()),
            "kubernetes" => (advisor.credential_ref.name.clone(), kubernetes_key.to_owned()),
            other => anyhow::bail!("advisor deployment {} uses unsupported credential store {other}", advisor.id),
        };
        Ok(Self { deployment_catalog_entity_id: advisor.id.to_string(), model_url: advisor.base_url.clone(), model_id: advisor.model_id.clone(), secret_name, secret_key, request_timeout_seconds: advisor.request_timeout_seconds.unwrap_or(agent_controller_core::DEFAULT_MODEL_REQUEST_TIMEOUT_SECONDS) })
    }
}

/// What the worker needs to call the advisor: its model, and where its key comes from. The key is the
/// advisor deployment's own on the direct path; through the gateway it uses the run's grant.
#[derive(Clone, Debug)]
struct AdvisorSettings {
    deployment_catalog_entity_id: String,
    model_url: String,
    model_id: String,
    secret_name: String,
    secret_key: String,
    /// The advisor deployment's own silence limit, not the executor's.
    request_timeout_seconds: u64,
}

/// What a worker clones: the address and the branch of the repository of its task.
#[derive(Debug, Eq, PartialEq)]
pub struct RepositoryCheckout {
    pub clone_url: String,
    pub base_ref: Option<String>,
}

struct ManagedCreateRequest<'a> {
    spec: &'a agent_controller_core::ManagedJobSpec,
    deployment: &'a agent_controller_core::ModelDeployment,
    repo_id: &'a str,
    run_id: &'a str,
    task_id: &'a str,
    repository_change_id: &'a str,
    grant_token: Option<&'a str>,
    task_prompt: Option<&'a str>,
    review_fix_expected: bool,
    resolved_skillsets: Option<&'a serde_json::Value>,
    review_instructions: Option<&'a str>,
    worker_platform_base_url: &'a str,
    role: agent_controller_core::ProfileRole,
    max_model_rounds: u32,
    max_tool_calls: u32,
    /// The stage list a coding run walks (REQ-ACI-018), serialized: what the profile's `process_ref`
    /// resolved to in the catalog, or the built-in default. `None` for roles that walk no process.
    process: Option<String>,
    /// REQ-ACI-016: the deployment that advises this run (the profile's `advisor_deployment`), when the
    /// profile names one and allows a consultation. `None`: the worker gets no advisor.
    advisor: Option<agent_controller_core::ModelDeployment>,
    /// Where a key held in the platform's SecretStore is fetched from.
    platform: &'a PlatformTaskClient,
}

/// Stable controller-side reference returned by an execution adapter lookup.
/// For Kubernetes, `operation_ref` is the deterministic Job name and the
/// idempotency key is the operation-key label used to recover it after a
/// lost submit response or controller restart.
#[derive(Clone, Debug, Eq, PartialEq)]
struct AgentExecutionReference {
    operation_ref: String,
    idempotency_key: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AgentExecutionCancellation {
    Pending,
    Confirmed,
}

/// Shared execution boundary for controller-owned agent operations. Stage
/// scheduling and Agent Run ownership stay in the controller; only the
/// infrastructure side effect and its lookup/observation/cancellation are
/// delegated to this adapter.
trait AgentExecutionAdapter: Send + Sync {
    async fn submit(&self, request: ManagedCreateRequest<'_>) -> anyhow::Result<()>;
    async fn submit_recovery(
        &self,
        spec: &agent_controller_core::ManagedJobSpec,
        recovery: &ResumedAgentRun,
        deployment: &agent_controller_core::ModelDeployment,
        worker_platform_base_url: &str,
        platform: &PlatformTaskClient,
    ) -> anyhow::Result<()>;
    async fn lookup(
        &self,
        idempotency_key: &str,
    ) -> anyhow::Result<Option<AgentExecutionReference>>;
    async fn observe(
        &self,
        operation: &AgentExecutionReference,
    ) -> anyhow::Result<Option<agent_controller_core::ObservedJob>>;
    async fn cancel(
        &self,
        operation: &AgentExecutionReference,
    ) -> anyhow::Result<AgentExecutionCancellation>;
}

/// What the platform issues for the registry of a run's image (`registry-pull-credential`).
#[derive(Clone, Deserialize)]
pub struct RegistryPullCredential {
    pub registry_host: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for RegistryPullCredential {
    // The password never reaches a log line or a panic message, whatever formats this.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryPullCredential").field("registry_host", &self.registry_host).field("username", &self.username).field("password", &"***").finish()
    }
}

/// The name of the pull Secret of a run (REQ-ARI-008). A Secret of its own, labelled apart from the run Secret: the run Secret is looked up
/// by its label and refuses to be deleted when two carry it.
fn pull_secret_name(run_id: &str) -> String {
    format!("agent-managed-pull-{}", label_value(run_id))
}

const PULL_SECRET_LABEL: &str = "platform.example/managed-pull-run";

/// The `kubernetes.io/dockerconfigjson` Secret the kubelet pulls the run's image with: the registry host AS THE IMAGE REFERENCE NAMES IT
/// (the kubelet looks credentials up by that host), the user, the password and their `auth` form.
fn pull_secret_manifest(name: &str, run_id: &str, credential: &RegistryPullCredential) -> serde_json::Value {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", credential.username, credential.password));
    let docker_config = serde_json::json!({"auths": {credential.registry_host.as_str(): {"username": credential.username, "password": credential.password, "auth": auth}}});
    serde_json::json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": name, "labels": {
            "app.kubernetes.io/name": "managed-agent",
            PULL_SECRET_LABEL: label_value(run_id),
        }},
        "type": "kubernetes.io/dockerconfigjson",
        "immutable": true,
        "stringData": {".dockerconfigjson": docker_config.to_string()},
    })
}

/// The Pod of the Job pulls its image with the run's pull Secret, when there is one. No Secret, no field: an anonymous registry changes nothing.
fn with_image_pull_secret(mut body: DynamicObject, pull_secret: Option<&str>) -> DynamicObject {
    if let Some(name) = pull_secret {
        body.data["spec"]["template"]["spec"]["imagePullSecrets"] = serde_json::json!([{"name": name}]);
    }
    body
}

/// The immutable per-run Secret: the run's grant and nothing else. The platform issues no provider key (REQ-MGW-001); the gateway holds
/// it. The Secret goes away with the run.
fn managed_run_secret(name: &str, run_id: &str, grant_token: &str) -> serde_json::Value {
    serde_json::json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": name, "labels": {
            "app.kubernetes.io/name": "managed-agent",
            "platform.example/managed-run": label_value(run_id),
        }},
        "type": "Opaque",
        "immutable": true,
        "stringData": {"token": grant_token},
    })
}

/// How the model returns tool calls, from the deployment's own compatibility
/// profile. This was read from a controller environment variable, which could
/// disagree with the catalog (a live run went to the wrong mode that way); the
/// deployment version is now the only source, and a profile the controller does
/// not know is refused rather than guessed.
fn tool_call_mode_for(compatibility_profile: &str) -> anyhow::Result<&'static str> {
    match compatibility_profile {
        "ollama-json-content-v1" => Ok("ollama-json-content"),
        "openai-chat-completions-v1" => Ok("standard"),
        other => anyhow::bail!("unknown model compatibility profile {other}"),
    }
}

impl ManagedWorkerConfig {
    /// `env` is injected so the choice of what comes from where can be tested
    /// without touching the process environment.
    fn build(
        platform_url: &str,
        task_prompt: Option<&str>,
        env: &dyn Fn(&str) -> Option<String>,
        deployment: Option<&agent_controller_core::ModelDeployment>,
    ) -> anyhow::Result<Self> {
        let required = |name: &str| -> anyhow::Result<String> {
            let value = env(name)
                .ok_or_else(|| anyhow::anyhow!("{name} is not configured for managed workers"))?;
            if value.trim().is_empty() {
                anyhow::bail!("{name} is empty");
            }
            Ok(value)
        };
        // What a deployment states is not asked of the environment.
        let model = |name: &str, from_deployment: Option<String>| -> anyhow::Result<String> {
            match from_deployment {
                Some(value) => Ok(value),
                None => required(name),
            }
        };

        let task_prompt = task_prompt
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| env("APP_WORKER_TASK_PROMPT"))
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!(
                "managed worker task description is empty and APP_WORKER_TASK_PROMPT is not configured"
            ))?;

        let command_timeout_seconds = env("APP_WORKER_COMMAND_TIMEOUT_SECONDS")
            .unwrap_or_else(|| "300".into());
        command_timeout_seconds.parse::<u64>().map_err(|_| {
            anyhow::anyhow!("APP_WORKER_COMMAND_TIMEOUT_SECONDS must be an integer")
        })?;

        let command_hard_cap_seconds = env("APP_WORKER_COMMAND_HARD_CAP_SECONDS");
        if let Some(raw) = &command_hard_cap_seconds {
            raw.parse::<u64>().ok().filter(|seconds| *seconds > 0).ok_or_else(|| {
                anyhow::anyhow!("APP_WORKER_COMMAND_HARD_CAP_SECONDS must be a whole number of seconds above zero")
            })?;
        }

        let tool_call_mode = match deployment {
            Some(deployment) => tool_call_mode_for(&deployment.compatibility_profile)?.to_owned(),
            None => env("APP_WORKER_MODEL_TOOL_CALL_MODE").unwrap_or_else(|| "standard".into()),
        };
        let base_ref = env("APP_WORKER_BASE_REF").unwrap_or_else(|| "master".into());
        let mut config = Self {
            platform_url: platform_url.to_owned(),
            // The repository to clone is the task's, found when the Job is created (`PlatformTaskClient::repository_checkout`);
            // what stands here is only the value of a deployment that still sets it, never required.
            repository_url: env("APP_WORKER_REPOSITORY_URL").unwrap_or_default(),
            base_ref: base_ref.clone(),
            publish_base_ref: env("AGENT_WORKER_PUBLISH_BASE_REF").unwrap_or(base_ref),
            review_fix: None,
            review_fix_expected: false,
            model_url: model("APP_WORKER_MODEL_URL", deployment.map(|d| d.base_url.clone()))?,
            model_id: model("APP_WORKER_MODEL_ID", deployment.map(|d| d.model_id.clone()))?,
            model_tool_call_mode: tool_call_mode,
            model_request_timeout_seconds: deployment.and_then(|d| d.request_timeout_seconds).unwrap_or(agent_controller_core::DEFAULT_MODEL_REQUEST_TIMEOUT_SECONDS),
            max_model_rounds: profile_default_max_model_rounds(),
            max_tool_calls: profile_default_max_tool_calls(),
            model_secret_name: model("APP_WORKER_MODEL_SECRET_NAME", deployment.map(|d| d.credential_ref.name.clone()))?,
            model_secret_key: env("APP_WORKER_MODEL_SECRET_KEY").unwrap_or_else(|| "api_key".into()),
            task_prompt,
            // Not required: the repository may name its own check (`.platform/agent.yaml`, read by the worker after the clone).
            check_command: env("APP_WORKER_CHECK_COMMAND").unwrap_or_default(),
            // REQ-MAR-015: the fixed compile check of the coding loop. Also optional -- the worker's
            // `workspace__check_compilation` refuses with the reason when neither side names one.
            compile_check_command: env("APP_WORKER_COMPILE_CHECK_COMMAND").unwrap_or_default(),
            allowed_commands: env("APP_WORKER_ALLOWED_COMMANDS").unwrap_or_else(|| "cargo,git".into()),
            command_timeout_seconds,
            command_hard_cap_seconds,
            tls_insecure: env("APP_WORKER_TLS_INSECURE").unwrap_or_else(|| "false".into()),
            worker_mode: "coding".into(),
            skills: None,
            stage_skillsets: None,
            review_instructions: String::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None,
            validation_image: env("APP_WORKER_VALIDATION_IMAGE").filter(|image| !image.trim().is_empty()),
            evidence_test_command: env("APP_WORKER_EVIDENCE_TEST_COMMAND").filter(|command| !command.trim().is_empty()),
            process: None,
            advisor: None,
            deployment_trace: None,
            gateway_url: env("APP_MODEL_GATEWAY_URL"),
            gateway_mode: None,
        };
        if let Some(deployment) = deployment {
            config.skills = deployment.skills.as_ref().map(serde_json::to_string).transpose()?;
            config.history_max_chars = deployment.history.as_ref().map(|h| h.max_chars);
            config.masking = deployment.masking.as_ref().map(serde_json::to_string).transpose()?;
            config.input_budget = deployment.input_budget.as_ref().map(serde_json::to_string).transpose()?;
            config.command_output = deployment.command_output.as_ref().map(serde_json::to_string).transpose()?;
            config.deployment_trace = Some(format!("{}@{}", deployment.id, deployment.version));
            config
                .model_url
                .parse::<reqwest::Url>()
                .map_err(|error| anyhow::anyhow!("model deployment URL is invalid: {error}"))?;
            if config.model_id.trim().is_empty() {
                anyhow::bail!("model deployment {} has an empty model id", deployment.id);
            }
        }
        Ok(config)
    }

    fn from_env_for_deployment(
        platform_url: &str,
        task_prompt: Option<&str>,
        deployment: &agent_controller_core::ModelDeployment,
    ) -> anyhow::Result<Self> {
        Self::for_deployment_with(platform_url, task_prompt, deployment, &|name| std::env::var(name).ok())
    }

    fn for_deployment_with(
        platform_url: &str,
        task_prompt: Option<&str>,
        deployment: &agent_controller_core::ModelDeployment,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Self> {
        if !matches!(deployment.credential_ref.store.as_str(), "kubernetes" | "platform") {
            anyhow::bail!(
                "managed worker deployment {} uses unsupported credential store {}",
                deployment.id,
                deployment.credential_ref.store
            );
        }
        Self::build(platform_url, task_prompt, env, Some(deployment))
    }
}

#[derive(Debug, Deserialize)]
pub struct CreatedAgentRun {
    pub id: String,
    pub status: String,
    pub grant_id: Option<String>,
    /// Returned once by create; delivered to the worker through a Secret.
    pub grant_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ResumedAgentRun {
    #[serde(default)]
    pub repo_id: String,
    /// The repository's organization, so recovery dispatch applies the same
    /// organization and assignment rules as the original dispatch.
    #[serde(default)]
    pub organization_id: Option<String>,
    pub run_id: String,
    pub parent_run_id: String,
    pub task_id: String,
    pub repository_change_id: String,
    pub task_prompt: String,
    /// The profile the interrupted run pinned, as the platform copied it to this run (REQ-ARI-008). Both are absent for a run made
    /// before the catalog of images.
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub profile_version: Option<u32>,
    #[serde(default = "profile_default_max_model_rounds")]
    pub max_model_rounds: u32,
    #[serde(default = "profile_default_max_tool_calls")]
    pub max_tool_calls: u32,
    pub checkpoint_id: String,
    pub fencing_epoch: i64,
    pub grant_token: String,
    pub workspace: ResumedWorkspace,
}

/// REQ-ARI-008: the worker profile of a recovery Job. A run that pinned a profile resumes on that version of it -- not on the current
/// version and not on any other ready profile, whose image the registry credentials issued for this run would not fit. A profile that
/// is not in the catalog, or not ready, blocks the recovery with the reason the catalog gives. A run without a profile (made before the
/// catalog of images) takes any ready profile, as before.
fn recovery_selection(
    catalog: &agent_controller_core::DispatchCatalog,
    recovery: &ResumedAgentRun,
) -> Result<agent_controller_core::DispatchSelection, String> {
    let requirements = agent_controller_core::TaskRequirements {
        required_capabilities: Vec::new(),
        optional_capabilities: Vec::new(),
        minimum_isolation: agent_controller_core::IsolationClass::Standard,
    };
    // Recovery dispatch must carry the same repository and organization facts
    // as the original dispatch: dropping them rejects every repository-scoped
    // assignment with `not_assigned` and leaves the continuation without a Job.
    let select = |catalog: &agent_controller_core::DispatchCatalog| {
        catalog
            .dispatch(&agent_controller_core::DispatchRequest {
                repo_id: recovery.repo_id.clone(),
                organization_id: recovery.organization_id.clone(),
                role: agent_controller_core::ProfileRole::Coding,
                requirements: requirements.clone(),
                in_flight: std::collections::BTreeMap::new(),
            })
            .map_err(|agent_controller_core::DispatchError::NoEligibleProfile { excluded }| {
                agent_controller_core::ProfileError::NoReadyProfile { excluded }
            })
    };
    let (catalog, pinned) = match (recovery.profile_id.as_deref(), recovery.profile_version) {
        (None, None) => return select(catalog).map_err(|error| format!("no eligible worker profile: {error:?}")),
        // A profile without a version would resolve to the current one: the platform sends both or neither.
        (Some(id), Some(version)) => (catalog.for_profile(id, Some(version)), format!("{id}@{version}")),
        _ => return Err("the resumed run names a profile without its version, or a version without its profile".into()),
    };
    select(&catalog).map_err(|error| match error {
        agent_controller_core::ProfileError::NoReadyProfile { excluded } if excluded.is_empty() => {
            format!("the profile {pinned} of the interrupted run is not in the catalog, or has no runtime")
        }
        error => format!("the profile {pinned} of the interrupted run cannot run: {error:?}"),
    })
}

#[derive(Debug, Deserialize)]
pub struct ResumedWorkspace {
    pub branch: String,
    #[serde(rename = "ref")]
    pub ref_name: String,
    pub base_sha: String,
    pub commit_sha: String,
}

#[derive(Debug, Deserialize)]
struct AgentRunStatusResponse {
    review_fix: Option<agent_controller_core::ReviewFixCheckout>,
    status: String,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    agent_task_id: Option<String>,
    #[serde(default)]
    gateway_mode: Option<String>,
    #[serde(default)]
    deployment_catalog_entity_id: Option<String>,
    /// REQ-ECI-004: the durable deployment version of this run, read by a
    /// retry so it continues the same configuration.
    #[serde(default)]
    deployment_version: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct CheckpointSummary {
    id: String,
    state: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ManagedJobIntent {
    pub id: String,
    pub repo_id: String,
    pub task_id: String,
    pub dedup_key: String,
    pub operation_key: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub attempt: i32,
    pub run_id: Option<String>,
    pub state: String,
    pub last_error: Option<String>,
    #[serde(default)]
    pub selection_explanation: Option<serde_json::Value>,
    #[serde(default)]
    pub lease_owner: Option<String>,
    #[serde(default)]
    pub next_reconcile_at: Option<String>,
    #[serde(default)]
    pub retry_at: Option<String>,
    /// REQ-ACI-020: the process definition this chain is pinned to, kept by the platform when the first
    /// attempt was reserved. Absent for a chain begun before pinning.
    #[serde(default)]
    pub process: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ProductProcessCancellationWork {
    repo_id: String,
    execution_id: String,
    operation_key: Option<String>,
    run_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ManagedTaskRecoveryWork {
    id: String,
    repo_id: String,
    task_id: String,
    run_id: String,
    operation_key: String,
    status: String,
}

#[derive(Debug)]
struct BudgetUnavailable {
    retry_at: Option<String>,
}

impl std::fmt::Display for BudgetUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "deployment token budget is unavailable (token_budget)")
    }
}

impl std::error::Error for BudgetUnavailable {}

#[derive(Debug, Deserialize, Clone)]
pub struct ManagedJobRetry {
    pub id: String,
    pub intent_id: String,
    pub repo_id: String,
    pub task_id: String,
    pub attempt: i32,
    pub parent_run_id: String,
    pub child_run_id: String,
    pub operation_key: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub profile_attempt: i32,
    pub escalation_level: i32,
    pub root_profile_id: String,
    pub root_profile_version: u32,
    pub state: String,
    pub last_error: Option<String>,
    #[serde(default)]
    pub active_time_remaining_seconds: Option<u64>,
    /// The process definition the chain is pinned to (REQ-ACI-020), as its intent holds it.
    #[serde(default)]
    pub process: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct ManagedRetryReservation {
    pub decision: String,
    pub retry: Option<ManagedJobRetry>,
}

/// `agent-work-continuity` task 2.6. Only the fields the adapter's own
/// `reconcile` call needs -- the platform's own journal row carries
/// more, but the controller has no use for the rest.
#[derive(Debug, Deserialize)]
pub struct DueExternalOperation {
    pub repo_id: String,
    pub operation_id: String,
    pub dedup_key: String,
}

#[derive(Debug, Deserialize)]
pub struct ReconcileOutcome {
    pub decision: String,
}

/// One bounded-reconciliation sweep: every operation the platform
/// reports as due gets exactly one real `reconcile` call through the
/// adapter, and its real result (never a fabricated one) is reported
/// back. A `reconcile` call that itself errors (the external system is
/// unreachable, say) is reported as `Unknown` -- the same "an
/// unanswered check is not the same as a negative answer" rule D3
/// already establishes, not silently dropped.
pub async fn reconcile_external_operations(
    client: &PlatformTaskClient,
    adapter: &ExternalHttpAdapter,
) -> anyhow::Result<()> {
    for op in client.list_due_external_operations().await? {
        let result = match adapter.reconcile(&op.operation_id, &op.dedup_key).await {
            Ok(result) => result,
            Err(error) => agent_controller_core::ReconcileResult::Unavailable(error.to_string()),
        };
        if let Err(error) = client.report_reconcile_result(&op.repo_id, &op.operation_id, &result).await {
            tracing::warn!(%error, operation_id = %op.operation_id, "failed to report an external-operation reconcile result to the platform");
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryJobAction {
    None,
    Transition {
        status: &'static str,
        summary: &'static str,
        outcome: &'static str,
    },
    DeleteSecret,
    DeleteJob,
}

fn recovery_job_action(
    run_status: &str,
    phase: agent_controller_core::JobPhase,
) -> RecoveryJobAction {
    if matches!(run_status, "waiting_feedback" | "waiting_human" | "waiting_external") {
        return match phase {
            agent_controller_core::JobPhase::Pending
            | agent_controller_core::JobPhase::Running
            | agent_controller_core::JobPhase::Succeeded
            | agent_controller_core::JobPhase::Failed => RecoveryJobAction::DeleteJob,
            agent_controller_core::JobPhase::Unknown => RecoveryJobAction::None,
        };
    }
    if is_terminal_agent_run(run_status) {
        return match phase {
            agent_controller_core::JobPhase::Succeeded
            | agent_controller_core::JobPhase::Failed => RecoveryJobAction::DeleteSecret,
            agent_controller_core::JobPhase::Pending
            | agent_controller_core::JobPhase::Running
            | agent_controller_core::JobPhase::Unknown => RecoveryJobAction::None,
        };
    }
    match phase {
        agent_controller_core::JobPhase::Pending | agent_controller_core::JobPhase::Running
            if run_status == "created" =>
        {
            RecoveryJobAction::Transition {
                status: "running",
                summary: "managed recovery Job is running",
                outcome: "job_running",
            }
        }
        agent_controller_core::JobPhase::Failed => RecoveryJobAction::Transition {
            status: "failed",
            summary: "managed recovery Job failed",
            outcome: "job_failed",
        },
        agent_controller_core::JobPhase::Succeeded => RecoveryJobAction::Transition {
            status: "failed",
            summary: "managed recovery Job exited without reporting a terminal Agent Run outcome",
            outcome: "worker_outcome_missing",
        },
        agent_controller_core::JobPhase::Pending
        | agent_controller_core::JobPhase::Running
        | agent_controller_core::JobPhase::Unknown => RecoveryJobAction::None,
    }
}

/// Kubernetes transport for the already-built, policy-derived Job spec.
/// Profile selection and reconciliation remain in `agent-controller-core`;
/// this adapter only talks to the cluster and never invents a fallback.
#[derive(Clone, Debug)]
pub struct KubernetesJobClient {
    jobs: Api<DynamicObject>,
    secrets: Api<DynamicObject>,
    pods: Api<DynamicObject>,
    namespace: String,
}

impl KubernetesJobClient {
    pub async fn in_cluster(namespace: impl Into<String>) -> anyhow::Result<Self> {
        let namespace = namespace.into();
        let client = Client::try_default().await?;
        let resource =
            ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk("batch", "v1", "Job"));
        let jobs = Api::namespaced_with(client.clone(), &namespace, &resource);
        let secret_resource =
            ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk("", "v1", "Secret"));
        let secrets = Api::namespaced_with(client.clone(), &namespace, &secret_resource);
        let pod_resource =
            ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk("", "v1", "Pod"));
        let pods = Api::namespaced_with(client, &namespace, &pod_resource);
        Ok(Self {
            jobs,
            secrets,
            pods,
            namespace,
        })
    }

    /// The pods of one Job, as the cluster returns them; a failed list is an error the caller turns into "the pod is unknown", never into
    /// a guess about the cause.
    async fn job_pods(&self, job_name: &str) -> anyhow::Result<Vec<serde_json::Value>> {
        let pods = self.pods.list(&ListParams::default().labels(&format!("job-name={job_name}"))).await?;
        pods.items.iter().map(|pod| Ok(serde_json::to_value(pod)?)).collect()
    }

    pub async fn list_by_operation_key(
        &self,
        operation_key: &str,
    ) -> anyhow::Result<Vec<agent_controller_core::ObservedJob>> {
        let selector = format!(
            "platform.example/operation-key={}",
            label_value(operation_key)
        );
        let jobs = self
            .jobs
            .list(&ListParams::default().labels(&selector))
            .await?;
        jobs.items
            .into_iter()
            .map(observed_job)
            .collect::<anyhow::Result<Vec<_>>>()
    }

    async fn list_recovery_jobs(
        &self,
    ) -> anyhow::Result<Vec<(String, String, String, agent_controller_core::JobPhase)>> {
        let jobs = self
            .jobs
            .list(&ListParams::default().labels("platform.example/recovery-run"))
            .await?;
        let mut observed = Vec::with_capacity(jobs.items.len());
        for job in jobs.items {
            let name = job.name_any();
            let run_id = match job.labels().get("platform.example/recovery-run").cloned() {
                Some(run_id) => run_id,
                None => {
                    tracing::warn!(job = %name, "skipping recovery Job without run-id label");
                    continue;
                }
            };
            let repo_id = match job.labels().get("platform.example/recovery-repo").cloned() {
                Some(repo_id) => repo_id,
                None => {
                    tracing::warn!(job = %name, run_id = %run_id, "skipping recovery Job without repo-id label");
                    continue;
                }
            };
            let phase = match observed_job(job) {
                Ok(observed) => observed.phase,
                Err(error) => {
                    tracing::warn!(job = %name, run_id = %run_id, %error, "skipping malformed recovery Job");
                    continue;
                }
            };
            observed.push((name, repo_id, run_id, phase));
        }
        Ok(observed)
    }

    /// Reconciles terminal Kubernetes outcomes with the platform-owned Agent
    /// Run. Secret deletion happens only after the platform confirms the run
    /// is terminal, so a failed transition cannot strand an unaudited result.
    pub async fn recovery_jobs(&self, client: &PlatformTaskClient) -> anyhow::Result<()> {
        for (job_name, repo_id, run_id, phase) in self.list_recovery_jobs().await? {
            let status = match client.agent_run_status(&repo_id, &run_id).await {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "recovery Job status could not be read; continuing sweep");
                    continue;
                }
            };
            match recovery_job_action(&status.status, phase) {
                RecoveryJobAction::Transition {
                    status,
                    summary,
                    outcome,
                } => {
                    if let Err(error) = client
                        .transition_agent_run(&repo_id, &run_id, status, summary, outcome)
                        .await
                    {
                        tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "recovery Agent Run transition failed; continuing sweep");
                    }
                }
                RecoveryJobAction::DeleteSecret => {
                    if let Err(error) = self.delete_recovery_secret_for_run(&run_id).await {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "recovery Secret cleanup failed; continuing sweep");
                    }
                }
                RecoveryJobAction::DeleteJob => {
                    if let Err(error) = self.jobs.delete(&job_name, &DeleteParams::default()).await {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "recovery Job cleanup failed; continuing sweep");
                    } else if let Err(error) = self.delete_recovery_secret_for_run(&run_id).await {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "recovery Secret cleanup failed; continuing sweep");
                    } else {
                        tracing::info!(namespace = %self.namespace, job = %job_name, run_id = %run_id, "waiting managed recovery Job released");
                    }
                }
                RecoveryJobAction::None => {}
            }
        }
        Ok(())
    }

    /// Creates only after the caller has reconciled the observed set. The
    /// operation-key label is also the server-side lookup boundary on restart.
    pub async fn create(&self, spec: &agent_controller_core::ManagedJobSpec) -> anyhow::Result<()> {
        let body = job_manifest(spec);
        self.jobs.create(&PostParams::default(), &body).await?;
        tracing::info!(namespace = %self.namespace, job = %spec.name, operation_key = %spec.operation_key, "managed Kubernetes Job created");
        Ok(())
    }

    /// Creates the managed task Job after the platform has atomically created
    /// the Agent Run and claimed the task. The token is delivered only through
    /// an immutable namespaced Secret; it is never placed in a Job label or log.
    pub(crate) async fn create_managed(&self, request: ManagedCreateRequest<'_>) -> anyhow::Result<()> {
        self.create_managed_with_env(request, &|name| std::env::var(name).ok()).await
    }

    /// `create_managed` with the controller's settings read from `env`, so a test states them instead of mutating the process.
    async fn create_managed_with_env(&self, request: ManagedCreateRequest<'_>, env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<()> {
        let ManagedCreateRequest {
            spec,
            deployment,
            repo_id,
            run_id,
            task_id,
            repository_change_id,
            grant_token,
            task_prompt,
            review_fix_expected,
            resolved_skillsets,
            review_instructions,
            worker_platform_base_url,
            role,
            max_model_rounds,
            max_tool_calls,
            process,
            advisor,
            platform,
        } = request;
        if task_id.trim().is_empty() {
            anyhow::bail!("managed task id is empty");
        }
        if repository_change_id.trim().is_empty() {
            anyhow::bail!("managed repository change id is empty");
        }
        if worker_platform_base_url.trim().is_empty() {
            anyhow::bail!("worker-visible platform base URL is empty");
        }
        let mut worker_config = ManagedWorkerConfig::for_deployment_with(
            worker_platform_base_url,
            task_prompt,
            deployment,
            env,
        ).map_err(|error| error.context(StartFailure(StartDiagnosticCode::BindingInvalid)))?;
        worker_config.stage_skillsets = resolved_skillsets
            .filter(|pins| pins.as_array().is_some_and(|items| !items.is_empty()))
            .map(serde_json::Value::to_string);
        worker_config.review_instructions = if matches!(role, agent_controller_core::ProfileRole::Reviewer | agent_controller_core::ProfileRole::Supervisor) {
            review_instructions.unwrap_or_default().to_owned()
        } else { String::new() };
        apply_run_limits(&mut worker_config, spec);
        worker_config.worker_mode = worker_mode_for(role).into();
        worker_config.review_fix_expected = review_fix_expected;
        worker_config.max_model_rounds = max_model_rounds;
        worker_config.max_tool_calls = max_tool_calls;
        worker_config.process = process;
        // The repository of this task, found before anything is created: a repository the platform cannot tell stops the
        // Job from starting, it does not fall back to some other repository.
        let checkout = platform.repository_checkout(repo_id, worker_platform_base_url).await.map_err(|error| error.context(StartFailure(StartDiagnosticCode::CheckoutUnavailable)))?;
        worker_config.repository_url = checkout.clone_url;
        if let Some(base_ref) = checkout.base_ref {
            worker_config.base_ref = base_ref;
        }
        worker_config.publish_base_ref = worker_config.base_ref.clone();
        let advisor_in_platform = advisor.as_ref().is_some_and(|advisor| advisor.credential_ref.store == "platform");
        let secret_name = format!("agent-managed-run-{}", label_value(run_id));
        if let Some(advisor) = &advisor {
            worker_config.advisor = Some(AdvisorSettings::for_deployment(advisor, &secret_name, &worker_config.model_secret_key)?);
        }
        let key_in_platform = deployment.credential_ref.store == "platform";
        let observed = self.list_by_operation_key(&spec.operation_key).await.map_err(|error| error.context(StartFailure(StartDiagnosticCode::JobLookupFailed)))?;
        if observed.len() > 1 {
            anyhow::bail!("refusing to reconcile multiple Jobs for operation key {}", spec.operation_key);
        }
        if observed.len() == 1 {
            return Ok(());
        }
        let through_gateway = platform.configure_worker_gateway(
            &mut worker_config, repo_id, run_id, &secret_name,
        ).await.map_err(|error| error.context(StartFailure(StartDiagnosticCode::BindingInvalid)))?;
        // REQ-MGW-001: the platform issues no provider key. A key in the platform SecretStore reaches the model only through the gateway,
        // so a run that is not routed through it cannot be started; this says why instead of starting a Job that fails at the model.
        if (key_in_platform || advisor_in_platform) && !through_gateway {
            return Err(anyhow::anyhow!("the deployment's key is in the platform SecretStore and the platform issues no provider key: route the run through the model gateway (APP_MODEL_GATEWAY_URL)")
                .context(StartFailure(StartDiagnosticCode::ModelSecretFailed)));
        }
        let mut created_secret = false;
        match self.secrets.get(&secret_name).await {
            Ok(_) => {}
            Err(error) if is_not_found(&error) => {
                let grant_token = grant_token.ok_or_else(|| anyhow::Error::new(GrantLostAfterRestart))?;
                if grant_token.trim().is_empty() {
                    return Err(anyhow::anyhow!("managed Agent Run did not return a grant token").context(StartFailure(StartDiagnosticCode::GrantLost)));
                }
                let secret = managed_run_secret(&secret_name, run_id, grant_token);
                self.secrets
                    .create(&PostParams::default(), &serde_json::from_value(secret)?)
                    .await.map_err(|error| anyhow::Error::new(error).context(StartFailure(StartDiagnosticCode::ModelSecretFailed)))?;
                created_secret = true;
            }
            Err(error) => return Err(anyhow::Error::new(error).context(StartFailure(StartDiagnosticCode::ModelSecretFailed))),
        }
        // REQ-ARI-008: the credentials of the registry of the image, as a pull Secret of this run.
        let pull_secret = self.ensure_pull_secret(platform, repo_id, run_id).await.map_err(|error| error.context(StartFailure(StartDiagnosticCode::PullSecretFailed)))?;
        let body = with_image_pull_secret(
            job_manifest_for_run(
                spec,
                &secret_name,
                repo_id,
                run_id,
                task_id,
                repository_change_id,
                &worker_config,
            ),
            pull_secret.as_ref().map(|(name, _)| name.as_str()),
        );
        if let Err(error) = self.jobs.create(&PostParams::default(), &body).await {
            let already_exists = matches!(&error, kube::Error::Api(response) if response.code == 409);
            if created_secret && job_create_error_is_definite_rejection(&error) {
                let _ = self.secrets.delete(&secret_name, &DeleteParams::default()).await;
            }
            if pull_secret.as_ref().is_some_and(|(_, created)| *created) && job_create_error_is_definite_rejection(&error) {
                let _ = self.delete_pull_secret_for_run(run_id).await;
            }
            if already_exists {
                return Ok(());
            }
            let code = if job_create_error_is_definite_rejection(&error) { StartDiagnosticCode::JobSubmitRejected } else { StartDiagnosticCode::JobSubmitUnknown };
            return Err(anyhow::Error::new(error).context(StartFailure(code)));
        }
        tracing::info!(
            namespace = %self.namespace,
            job = %spec.name,
            run_id,
            operation_key = %spec.operation_key,
            "managed task Job created with namespaced Secret delivery"
        );
        Ok(())
    }

    /// Reconciles managed task Jobs from observed Kubernetes phases. A
    /// successful container is not accepted as an Agent Run success until the
    /// worker has reported its terminal outcome; the worker's transition is
    /// therefore the primary path and this sweep only handles failed Jobs and
    /// the created/running visibility transition.
    pub async fn managed_jobs(&self, client: &PlatformTaskClient) -> anyhow::Result<()> {
        let jobs = self
            .jobs
            .list(&ListParams::default().labels("platform.example/managed-run"))
            .await?;
        for job in jobs.items {
            let job_name = job.name_any();
            let Some(run_id) = job.labels().get("platform.example/managed-run").cloned() else {
                tracing::warn!(job = %job_name, "skipping managed Job without run-id label");
                continue;
            };
            let Some(repo_id) = job.labels().get("platform.example/managed-repo").cloned() else {
                tracing::warn!(job = %job_name, run_id = %run_id, "skipping managed Job without repo-id label");
                continue;
            };
            let task_label = job.labels().get("platform.example/managed-task").cloned();
            let operation_key = job.annotations().get("platform.example/operation-key").cloned();
            let job_status = serde_json::json!({"status": job.data.get("status").cloned().unwrap_or_default()});
            let phase = match observed_job(job) {
                Ok(observed) => observed.phase,
                Err(error) => {
                    tracing::warn!(job = %job_name, run_id = %run_id, %error, "skipping malformed managed Job");
                    continue;
                }
            };
            let status = match client.agent_run_status(&repo_id, &run_id).await {
                Ok(status) => status,
                Err(error) => {
                    if let (Some(task), Some(operation)) = (task_label.as_deref(), operation_key.as_deref()) {
                        DiagnosticTarget { repo: &repo_id, task, operation, run: Some(&run_id) }.report(client, StartDiagnosticCode::CallbackFailed).await;
                    }
                    tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "managed Job status could not be read; continuing sweep");
                    continue;
                }
            };
            let task = status.agent_task_id.as_deref().or(task_label.as_deref());
            let target = task.zip(operation_key.as_deref()).map(|(task, operation)| DiagnosticTarget { repo: &repo_id, task, operation, run: Some(&run_id) });
            // A diagnostic names what is still to happen to a run: once the run has ended there is nothing left to say, and the platform
            // refuses such a write, so the sweep would warn about it on every pass for the lifetime of the Job.
            if let Some(target) = target.filter(|_| !is_terminal_agent_run(status.status.as_str())) {
                match phase {
                    agent_controller_core::JobPhase::Pending => target.report(client, StartDiagnosticCode::WorkerStartPending).await,
                    agent_controller_core::JobPhase::Failed => target.report(client, StartDiagnosticCode::WorkerStartFailed).await,
                    agent_controller_core::JobPhase::Succeeded if matches!(status.status.as_str(), "created" | "running") => target.report(client, StartDiagnosticCode::WorkerOutcomeMissing).await,
                    _ => {}
                }
            }
            match (phase, status.status.as_str()) {
                (_, "waiting_feedback" | "waiting_human" | "waiting_external") => {
                    // The worker has checkpointed and yielded ownership. Its
                    // Job may exit successfully without a terminal run state;
                    // remove the one-shot grant Secret but preserve the wait.
                    if let Err(error) = self.delete_managed_secret_for_run(&run_id).await {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "managed Secret cleanup failed; continuing sweep");
                    }
                }
                (agent_controller_core::JobPhase::Pending | agent_controller_core::JobPhase::Running, "created") => {
                    if let Err(error) = client.transition_agent_run(&repo_id, &run_id, "running", "managed Kubernetes Job is running", "job_running").await {
                        if let Some(target) = target { target.report(client, StartDiagnosticCode::CallbackFailed).await; }
                        tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "managed Agent Run transition failed; continuing sweep");
                    }
                }
                (agent_controller_core::JobPhase::Failed, status)
                    if !is_terminal_agent_run(status) =>
                {
                    let pods = self.job_pods(&job_name).await.unwrap_or_else(|error| {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "pods of the failed managed Job could not be read; the outcome is recorded without them");
                        Vec::new()
                    });
                    let ended = job_outcome::failed_job_outcome(&job_status, &pods);
                    if let Err(error) = client.transition_agent_run(&repo_id, &run_id, "failed", ended.summary, ended.outcome).await {
                        if let Some(target) = target { target.report(client, StartDiagnosticCode::CallbackFailed).await; }
                        tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "managed Agent Run failure transition failed; continuing sweep");
                    } else if let Err(error) = self.delete_managed_secret_for_run(&run_id).await {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "managed Secret cleanup failed; continuing sweep");
                    }
                }
                (_, status) if is_terminal_agent_run(status) => {
                    if let Err(error) = self.delete_managed_secret_for_run(&run_id).await {
                        tracing::warn!(job = %job_name, run_id = %run_id, %error, "managed Secret cleanup failed; continuing sweep");
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// REQ-ARI-008: the pull Secret of the run, made from the credentials the platform issues for the registry of the run's image. An existing
    /// one is kept (a retry converges on it); the platform answering no credentials (anonymous registry) leaves the Job without one; a refusal
    /// of the platform is an error, so the Job is not created only to stand in `ImagePullBackOff` far from the cause.
    async fn ensure_pull_secret(&self, platform: &PlatformTaskClient, repo_id: &str, run_id: &str) -> anyhow::Result<Option<(String, bool)>> {
        let name = pull_secret_name(run_id);
        match self.secrets.get(&name).await {
            Ok(_) => return Ok(Some((name, false))),
            Err(error) if is_not_found(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let Some(credential) = platform.registry_pull_credential(repo_id, run_id).await? else {
            return Ok(None);
        };
        let manifest = pull_secret_manifest(&name, run_id, &credential);
        match self.secrets.create(&PostParams::default(), &serde_json::from_value(manifest)?).await {
            Ok(_) => Ok(Some((name, true))),
            Err(kube::Error::Api(response)) if response.code == 409 => Ok(Some((name, false))),
            Err(error) => Err(error.into()),
        }
    }

    /// Removes the pull Secret of a run, if it has one, with the run's other Secrets.
    async fn delete_pull_secret_for_run(&self, run_id: &str) -> anyhow::Result<()> {
        let selector = format!("{PULL_SECRET_LABEL}={}", label_value(run_id));
        for secret in self.secrets.list(&ListParams::default().labels(&selector)).await?.items {
            self.secrets.delete(&secret.name_any(), &DeleteParams::default()).await?;
        }
        Ok(())
    }

    async fn delete_managed_secret_for_run(&self, run_id: &str) -> anyhow::Result<()> {
        self.delete_pull_secret_for_run(run_id).await?;
        let selector = format!("platform.example/managed-run={}", label_value(run_id));
        let secrets = self
            .secrets
            .list(&ListParams::default().labels(&selector))
            .await?;
        if secrets.items.len() > 1 {
            anyhow::bail!("refusing to delete multiple managed Secrets for run {run_id}");
        }
        if let Some(secret) = secrets.items.into_iter().next() {
            self.secrets.delete(&secret.name_any(), &DeleteParams::default()).await?;
        }
        Ok(())
    }

    /// Delivers a newly-issued continuation token through a namespaced,
    /// immutable Kubernetes Secret and references it from the Job pod. The
    /// token is never placed in Kafka, labels, the intent ledger or logs.
    /// Secret creation is intentionally coupled to Job creation: a failed Job
    /// create removes the just-created Secret so an unusable credential does
    /// not remain in the namespace.
    pub async fn create_recovery(
        &self,
        spec: &agent_controller_core::ManagedJobSpec,
        recovery: &ResumedAgentRun,
        deployment: &agent_controller_core::ModelDeployment,
        worker_platform_base_url: &str,
        platform: &PlatformTaskClient,
    ) -> anyhow::Result<()> {
        if worker_platform_base_url.trim().is_empty() {
            anyhow::bail!("worker-visible platform base URL is empty");
        }
        // The recovery runs the deployment its run pinned, exactly as the
        // dispatch does. Reading APP_WORKER_MODEL_* instead sent the gateway a
        // model id from the deployment-wide default and the provider refused it.
        let mut worker_config = ManagedWorkerConfig::from_env_for_deployment(
            worker_platform_base_url,
            Some(&recovery.task_prompt),
            deployment,
        )?;
        apply_run_limits(&mut worker_config, spec);
        worker_config.max_model_rounds = recovery.max_model_rounds;
        worker_config.max_tool_calls = recovery.max_tool_calls;
        let task = PlatformTaskClient::task_details(platform, &recovery.repo_id, &recovery.task_id).await?;
        worker_config.review_fix_expected = task.skill_tags.iter().any(|tag| tag == "ai-review-fix");
        worker_config.stage_skillsets = task.resolved_skillsets
            .filter(|pins| pins.as_array().is_some_and(|items| !items.is_empty()))
            .map(|pins| pins.to_string());
        worker_config.base_ref = recovery.workspace.branch.clone();
        // The clone target is the run's own repository, exactly as at dispatch;
        // the controller's APP_WORKER_REPOSITORY_URL is only a deployment default
        // and pointed every recovery at the wrong repository.
        let checkout = platform.repository_checkout(&recovery.repo_id, worker_platform_base_url).await?;
        worker_config.repository_url = checkout.clone_url;
        if let Some(base_ref) = checkout.base_ref {
            worker_config.publish_base_ref = base_ref;
        }
        // The recovery Secret carries only the grant, so whether the run is routed changes nothing here.
        let _ = platform.configure_worker_gateway(
            &mut worker_config, &recovery.repo_id, &recovery.run_id,
            &format!("agent-recovery-{}", recovery.run_id),
        ).await?;
        self.create_recovery_with(spec, recovery, &worker_config, platform).await
    }

    async fn create_recovery_with(
        &self,
        spec: &agent_controller_core::ManagedJobSpec,
        recovery: &ResumedAgentRun,
        worker_config: &ManagedWorkerConfig,
        platform: &PlatformTaskClient,
    ) -> anyhow::Result<()> {
        // REQ-ARI-008: asked first, so a refusal of the platform leaves neither a Secret nor a Job. A run without a profile has no image
        // of the catalog, and the platform answers such a run with a refusal: it is not asked.
        let pull_secret = if recovery.profile_id.is_some() {
            self.ensure_pull_secret(platform, &recovery.repo_id, &recovery.run_id).await?
        } else {
            None
        };
        let created_pull_secret = pull_secret.as_ref().is_some_and(|(_, created)| *created);
        let secret_name = format!("agent-recovery-{}", recovery.run_id);
        let secret = serde_json::json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {"name": secret_name, "labels": {
                "app.kubernetes.io/name": "managed-agent",
                "platform.example/recovery-run": label_value(&recovery.run_id),
                "platform.example/checkpoint": label_value(&recovery.checkpoint_id),
            }},
            "type": "Opaque",
            "immutable": true,
            "stringData": {"token": recovery.grant_token},
        });
        if let Err(error) = self.secrets.create(&PostParams::default(), &serde_json::from_value(secret)?).await {
            if created_pull_secret {
                let _ = self.delete_pull_secret_for_run(&recovery.run_id).await;
            }
            return Err(error.into());
        }
        let body = with_image_pull_secret(
            job_manifest_with_recovery(spec, &secret_name, recovery, worker_config),
            pull_secret.as_ref().map(|(name, _)| name.as_str()),
        );
        if let Err(error) = self.jobs.create(&PostParams::default(), &body).await {
            if job_create_error_is_definite_rejection(&error) {
                let _ = self
                    .secrets
                    .delete(&secret_name, &DeleteParams::default())
                    .await;
                if created_pull_secret {
                    let _ = self.delete_pull_secret_for_run(&recovery.run_id).await;
                }
            }
            return Err(error.into());
        }
        tracing::info!(namespace = %self.namespace, job = %spec.name, run_id = %recovery.run_id, checkpoint_id = %recovery.checkpoint_id, fencing_epoch = recovery.fencing_epoch, "managed recovery Job created with namespaced Secret delivery");
        Ok(())
    }

    /// Removes the one recovery Secret associated with a terminal run. The
    /// lookup is label-scoped and fails closed on duplicates; callers should
    /// invoke it only after the platform has confirmed the Job outcome and
    /// Agent Run transition.
    pub async fn delete_recovery_secret_for_run(&self, run_id: &str) -> anyhow::Result<()> {
        self.delete_pull_secret_for_run(run_id).await?;
        let selector = format!("platform.example/recovery-run={}", label_value(run_id));
        let secrets = self
            .secrets
            .list(&ListParams::default().labels(&selector))
            .await?;
        if secrets.items.len() > 1 {
            anyhow::bail!("refusing to delete multiple recovery Secrets for run {run_id}");
        }
        if let Some(secret) = secrets.items.into_iter().next() {
            let name = secret.name_any();
            self.secrets.delete(&name, &DeleteParams::default()).await?;
            tracing::info!(namespace = %self.namespace, run_id, secret = %name, "recovery Secret deleted after terminal run");
        }
        Ok(())
    }

    /// Applies the pure reconciliation decision to the live cluster. The
    /// intent must already be durable; absence of it is a hard blocker and
    /// therefore cannot accidentally turn into a Kubernetes create.
    pub async fn reconcile(
        &self,
        intent_exists: bool,
        spec: agent_controller_core::ManagedJobSpec,
    ) -> anyhow::Result<agent_controller_core::ReconcileAction> {
        let observed = self.list_by_operation_key(&spec.operation_key).await?;
        let operation_key = spec.operation_key.clone();
        let action =
            agent_controller_core::reconcile_job(&operation_key, intent_exists, spec, &observed);
        if let agent_controller_core::ReconcileAction::Create(job) = &action
            && let Err(error) = self.create(job).await
        {
            // Two replicas can both observe an empty set between list and
            // create. Kubernetes' deterministic Job name is the shared
            // compare-and-set boundary: one create wins, the other gets
            // AlreadyExists and must converge on the winner on its next
            // bounded tick instead of reporting a false dispatch failure.
            if !is_already_exists(&error) {
                return Err(error);
            }
            tracing::info!(
                operation_key = %job.operation_key,
                "managed Job already created by another controller replica; adopting on next reconciliation"
            );
        }
        Ok(action)
    }

    /// Releases a completed or waiting execution environment. It refuses to
    /// guess when duplicate Jobs are present, preserving the evidence needed
    /// for operator remediation.
    pub async fn delete_for_operation_key(&self, operation_key: &str) -> anyhow::Result<()> {
        let observed = self.list_by_operation_key(operation_key).await?;
        if observed.len() > 1 {
            anyhow::bail!("refusing to delete multiple Jobs for operation key {operation_key}");
        }
        if let Some(job) = observed.into_iter().next() {
            self.jobs
                .delete(&job.name, &DeleteParams::default())
                .await?;
            tracing::info!(namespace = %self.namespace, job = %job.name, operation_key, "managed Kubernetes Job deleted");
        }
        Ok(())
    }

    /// Requests deletion of at most one owned Job. A later reconciliation must
    /// observe absence before it can acknowledge cancellation to the platform.
    pub async fn cancel_for_operation_key(&self, operation_key: &str) -> anyhow::Result<bool> {
        let observed = self.list_by_operation_key(operation_key).await?;
        if observed.len() > 1 {
            anyhow::bail!("refusing to cancel multiple Jobs for operation key {operation_key}");
        }
        let Some(job) = observed.into_iter().next() else { return Ok(true); };
        self.jobs.delete(&job.name, &DeleteParams::default()).await?;
        tracing::info!(namespace = %self.namespace, job = %job.name, operation_key, "managed Kubernetes Job cancellation requested");
        Ok(false)
    }
}

impl AgentExecutionAdapter for KubernetesJobClient {
    async fn submit(&self, request: ManagedCreateRequest<'_>) -> anyhow::Result<()> {
        self.create_managed(request).await
    }

    async fn submit_recovery(
        &self,
        spec: &agent_controller_core::ManagedJobSpec,
        recovery: &ResumedAgentRun,
        deployment: &agent_controller_core::ModelDeployment,
        worker_platform_base_url: &str,
        platform: &PlatformTaskClient,
    ) -> anyhow::Result<()> {
        if let Some(operation) = self.lookup(&spec.operation_key).await?
            && self.observe(&operation).await?.is_some()
        {
            return Ok(());
        }
        self.create_recovery(spec, recovery, deployment, worker_platform_base_url, platform)
            .await
    }

    async fn lookup(
        &self,
        idempotency_key: &str,
    ) -> anyhow::Result<Option<AgentExecutionReference>> {
        let observed = self.list_by_operation_key(idempotency_key).await?;
        if observed.len() > 1 {
            anyhow::bail!("refusing to resolve multiple agent operations for idempotency key {idempotency_key}");
        }
        Ok(observed
            .into_iter()
            .next()
            .map(|job| AgentExecutionReference {
                operation_ref: job.name,
                idempotency_key: idempotency_key.to_owned(),
            }))
    }

    async fn observe(
        &self,
        operation: &AgentExecutionReference,
    ) -> anyhow::Result<Option<agent_controller_core::ObservedJob>> {
        match self.jobs.get(&operation.operation_ref).await {
            Ok(job) => {
                let observed = observed_job(job)?;
                if observed.operation_key != operation.idempotency_key {
                    anyhow::bail!(
                        "agent execution reference {} resolved to a different idempotency key",
                        operation.operation_ref
                    );
                }
                Ok(Some(observed))
            }
            Err(error) if is_not_found(&error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn cancel(
        &self,
        operation: &AgentExecutionReference,
    ) -> anyhow::Result<AgentExecutionCancellation> {
        if self.cancel_for_operation_key(&operation.idempotency_key).await? {
            Ok(AgentExecutionCancellation::Confirmed)
        } else {
            Ok(AgentExecutionCancellation::Pending)
        }
    }
}

fn is_not_found(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 404)
}

fn is_already_exists(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<kube::Error>()
        .is_some_and(|error| matches!(error, kube::Error::Api(response) if response.code == 409))
}

/// Delete a newly created run Secret only when the API proves it rejected the
/// Job. A timeout, 5xx, throttling response, or AlreadyExists race can hide an
/// accepted create; retaining the Secret lets the durable operation-key lookup
/// recover that Job without stranding its grant.
fn job_create_error_is_definite_rejection(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response)
        if (400..500).contains(&response.code)
            && !matches!(response.code, 408 | 409 | 429))
}

fn label_value(operation_key: &str) -> String {
    agent_controller_core::kubernetes_label_value(operation_key)
}

/// The task event is the only untrusted role hint.  It is translated into a
/// catalog role before profile selection and then into an explicit worker
/// mode in the Job manifest.  Every other task remains coding by default.
fn dispatch_role(skill_tags: &[String]) -> agent_controller_core::ProfileRole {
    let tagged = |name: &str| skill_tags.iter().any(|tag| tag.trim().eq_ignore_ascii_case(name));
    if tagged("explore") {
        agent_controller_core::ProfileRole::Explore
    } else if tagged("reviewer") {
        agent_controller_core::ProfileRole::Reviewer
    } else if tagged("supervisor") {
        agent_controller_core::ProfileRole::Supervisor
    } else if tagged("propose") {
        agent_controller_core::ProfileRole::Propose
    } else {
        agent_controller_core::ProfileRole::Coding
    }
}

/// A task tag that is in its organization's stack dictionary (a language, a stack, a framework) is a requirement: only a profile whose image
/// carries that stack may take the task (REQ-ARI-004), so a `kotlin` task never lands on a `java` image. Every other tag stays what it
/// always was, an operator-authored matching hint. Role routing remains an explicit dispatch mode.
fn task_requirements_from_tags(catalog: &agent_controller_core::DispatchCatalog, organization_id: Option<&str>, skill_tags: &[String]) -> agent_controller_core::TaskRequirements {
    let tags: Vec<String> = skill_tags
        .iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty() && !tag.starts_with("product-process-profile:") && !tag.to_ascii_lowercase().starts_with(agent_controller_core::AGENT_TAG_PREFIX))
        .collect();
    let (mut required_capabilities, optional_capabilities) = catalog.split_task_tags(organization_id, &tags);
    // `agent:<name>` names the agent the task asks for: the profile or its deployment has to carry that capability. The tag only
    // narrows the choice; a capability nobody carries leaves the task waiting with `missing_capability:agent:<name>`.
    required_capabilities.extend(agent_controller_core::agent_capability_tags(skill_tags));
    agent_controller_core::TaskRequirements {
        required_capabilities,
        optional_capabilities,
        minimum_isolation: agent_controller_core::IsolationClass::Standard,
    }
}

/// What the controller records when no profile takes a task (the dispatch evaluation a person reads to see why it waits). A stack no profile
/// carries (REQ-ARI-004) is named in `reason` as `no_profile_for_stack: <tag>`, which the task's wait line shows; any other cause stays in
/// `excluded_candidates`.
fn waiting_explanation(catalog: &agent_controller_core::DispatchCatalog, request: &agent_controller_core::DispatchRequest, excluded: &[String]) -> serde_json::Value {
    let missing_stack = catalog.missing_stack(request);
    serde_json::json!({
        "role": request.role,
        "required_capabilities": request.requirements.required_capabilities,
        "optional_hints": request.requirements.optional_capabilities,
        "minimum_isolation": request.requirements.minimum_isolation,
        "excluded_candidates": excluded,
        "reason": missing_stack.map(|stack| format!("no_profile_for_stack: {stack}")),
    })
}

/// REQ-ECI-001: the execution configuration a task pins. A profile pin is the
/// existing product-process binding; a deployment pin is its optional sibling.
/// The platform authorises who may write these tags, and the controller only
/// reads them: it never sets or changes an owner's pin (REQ-ECI-005).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionPin {
    pub profile_id: String,
    pub profile_version: u32,
    /// `None` is a Partial Pin: the profile is fixed, its deployment is resolved
    /// once by the existing runtime assignment and then frozen in the intent.
    pub deployment: Option<(String, u32)>,
}

fn parse_pin_binding<'a>(binding: &'a str, what: &str) -> anyhow::Result<(&'a str, u32)> {
    let (id, version) = binding
        .rsplit_once('@')
        .ok_or_else(|| anyhow::anyhow!("invalid {what} pin: expected <id>@<version>"))?;
    let version: u32 = version
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid {what} pin version"))?;
    if id.is_empty() || version == 0 || id.chars().any(char::is_whitespace) {
        anyhow::bail!("invalid {what} pin");
    }
    Ok((id, version))
}

fn execution_pin(skill_tags: &[String]) -> anyhow::Result<Option<ExecutionPin>> {
    let mut profile = None;
    let mut deployment = None;
    for tag in skill_tags {
        if let Some(binding) = tag.strip_prefix("product-process-profile:") {
            if profile.is_some() {
                anyhow::bail!("duplicate product-process profile pin");
            }
            let (id, version) = parse_pin_binding(binding, "product-process profile")?;
            profile = Some((id.to_owned(), version));
        } else if let Some(binding) = tag.strip_prefix("product-process-deployment:") {
            if deployment.is_some() {
                anyhow::bail!("duplicate product-process deployment pin");
            }
            let (id, version) = parse_pin_binding(binding, "product-process deployment")?;
            deployment = Some((id.to_owned(), version));
        }
    }
    match (profile, deployment) {
        (None, Some(_)) => anyhow::bail!("a product-process deployment pin requires a profile pin"),
        (None, None) => Ok(None),
        (Some((profile_id, profile_version)), deployment) => Ok(Some(ExecutionPin {
            profile_id,
            profile_version,
            deployment,
        })),
    }
}

/// REQ-ECI-001/002: the catalog a task may select from. Auto Resolution keeps
/// the whole catalog. A Partial Pin fixes the profile. A Full Pin additionally
/// fixes the deployment and keeps only the runtime that names exactly it, so
/// an assignment pointing elsewhere is a mismatch, not a different choice.
fn catalog_for_task(catalog: &agent_controller_core::DispatchCatalog, skill_tags: &[String]) -> anyhow::Result<agent_controller_core::DispatchCatalog> {
    let mut eligible = if let Some(pin) = execution_pin(skill_tags)? {
        let mut pinned = catalog.for_profile(&pin.profile_id, Some(pin.profile_version));
        if let Some((deployment_id, deployment_version)) = &pin.deployment {
            pinned.deployments.retain(|deployment| deployment.id == *deployment_id && deployment.version == *deployment_version);
            pinned.runtimes.retain(|runtime| runtime.deployment_id == *deployment_id && runtime.deployment_version == *deployment_version);
        }
        pinned
    } else {
        catalog.clone()
    };
    if skill_tags.iter().any(|tag| tag == "ai-review-fix") {
        eligible.profiles.retain(|profile| profile.allowed_tools.iter().any(|tool| tool == "apply_review_fix"));
        eligible.runtimes.retain(|runtime| eligible.profiles.iter().any(|profile| profile.id == runtime.profile_id && profile.version == runtime.profile_version));
    }
    Ok(eligible)
}

/// REQ-ECI-002: a pinned task is dispatched only from a catalog the platform
/// has confirmed. The bootstrap may not know the pinned entities and a
/// last-good snapshot may be stale, so both fail closed. An unpinned task keeps
/// the automatic resolution it had from any catalog the controller holds.
pub fn pinned_dispatch_block(status: &catalog_sync::CatalogStatus, pin: Option<&ExecutionPin>) -> Option<&'static str> {
    pin?;
    match status.source {
        catalog_sync::CatalogSource::Platform if status.error.is_none() => None,
        catalog_sync::CatalogSource::Platform => Some(
            "the pinned execution configuration is not confirmed: the platform catalog carries a sync error",
        ),
        catalog_sync::CatalogSource::Env => Some(
            "the pinned execution configuration is not confirmed by the platform yet: the controller is still dispatching from the bootstrap catalog",
        ),
        catalog_sync::CatalogSource::LastGood => Some(
            "the pinned execution configuration cannot be confirmed: the last catalog poll failed, so dispatch stays blocked instead of falling back to another runtime",
        ),
    }
}

/// REQ-ECI-003: the selection a dispatch is about to persist must be exactly
/// the pinned pair. The catalog restriction should already guarantee it; this
/// check makes a regression a named block instead of a silent substitution.
pub fn selection_matches_pin(
    selection: &agent_controller_core::DispatchSelection,
    pin: Option<&ExecutionPin>,
) -> Result<(), String> {
    let Some(pin) = pin else { return Ok(()) };
    if selection.profile.id != pin.profile_id || selection.profile.version != pin.profile_version {
        return Err(format!(
            "selected profile {}@{} does not match pinned profile {}@{}",
            selection.profile.id, selection.profile.version, pin.profile_id, pin.profile_version
        ));
    }
    if let Some((deployment_id, deployment_version)) = &pin.deployment
        && (selection.deployment.id != *deployment_id || selection.deployment.version != *deployment_version)
    {
        return Err(format!(
            "selected deployment {}@{} does not match pinned deployment {deployment_id}@{deployment_version}",
            selection.deployment.id, selection.deployment.version
        ));
    }
    Ok(())
}

/// REQ-ECI-002: the pinned components must actually be present, ready and
/// compatible in the confirmed catalog. The reason names what was expected and
/// what is missing; it never contains credentials. The catalog passed here is
/// already restricted by `catalog_for_task`.
pub fn pin_catalog_violation(catalog: &agent_controller_core::DispatchCatalog, pin: Option<&ExecutionPin>) -> Option<String> {
    let pin = pin?;
    let Some(profile) = catalog.profiles.iter().find(|profile| {
        profile.id == pin.profile_id && profile.version == pin.profile_version
    }) else {
        return Some(format!(
            "pinned profile {}@{} is not in the confirmed catalog",
            pin.profile_id, pin.profile_version
        ));
    };
    if !profile.ready {
        return Some(format!(
            "pinned profile {}@{} is not ready",
            pin.profile_id, pin.profile_version
        ));
    }
    match &pin.deployment {
        Some((deployment_id, deployment_version)) => {
            let Some(deployment) = catalog.deployments.iter().find(|deployment| {
                deployment.id == *deployment_id && deployment.version == *deployment_version
            }) else {
                return Some(format!(
                    "pinned deployment {deployment_id}@{deployment_version} is not in the confirmed catalog"
                ));
            };
            if !deployment.ready {
                return Some(format!("pinned deployment {deployment_id}@{deployment_version} is not ready"));
            }
            let linked = catalog.runtimes.iter().any(|runtime| {
                runtime.profile_id == pin.profile_id
                    && runtime.profile_version == pin.profile_version
                    && runtime.deployment_id == *deployment_id
                    && runtime.deployment_version == *deployment_version
            });
            if !linked {
                return Some(format!(
                    "no runtime assignment links pinned profile {}@{} to pinned deployment {deployment_id}@{deployment_version}",
                    pin.profile_id, pin.profile_version
                ));
            }
        }
        None => {
            if !catalog.runtimes.iter().any(|runtime| {
                runtime.profile_id == pin.profile_id && runtime.profile_version == pin.profile_version
            }) {
                return Some(format!(
                    "no runtime assignment exists for pinned profile {}@{}",
                    pin.profile_id, pin.profile_version
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod product_process_profile_tests {
    use super::{catalog_for_task, execution_pin, pin_catalog_violation, pinned_dispatch_block, selection_matches_pin, ExecutionPin};
    use crate::catalog_sync::{CatalogSource, CatalogStatus};
    use std::time::Duration;

    #[test]
    fn controller_dispatch_catalog_is_restricted_to_the_pinned_explore_profile() {
        let profile = |id: &str| agent_controller_core::AgentProfile { unready_reason: None,
            id: id.into(), version: 1, ready: true, capabilities: vec!["explore".into()], allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 1, escalation_depth: 0, advisor_consultations_per_attempt: 0,
            max_model_rounds: 32, max_tool_calls: 256,
            budget_source: agent_controller_core::ProfileBudgetSource::Profile,
            process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 30, max_model_limit_wait_seconds: 3600, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let runtime = |id: &str| agent_controller_core::ProfileRuntime {
            profile_id: id.into(), profile_version: 1, role: agent_controller_core::ProfileRole::Explore,
            organization_id: None,
            deployment_id: "explore-model".into(), deployment_version: 1, priority: 1, max_concurrency: 1, allowed_networks: Vec::new(),
        };
        let catalog = agent_controller_core::DispatchCatalog {
            profiles: vec![profile("default"), profile("discovery-worker")],
            runtimes: vec![runtime("default"), runtime("discovery-worker")],
            ..Default::default()
        };
        let selected = catalog_for_task(&catalog, &["explore".into(), "product-process-profile:discovery-worker@1".into()]).unwrap();
        assert_eq!(selected.profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["discovery-worker"]);
        assert_eq!(selected.runtimes.iter().map(|r| r.profile_id.as_str()).collect::<Vec<_>>(), vec!["discovery-worker"]);
    }

    /// REQ-ECI-001: Full Pin names both components, Partial Pin names only the
    /// profile, and an unpinned task is Auto Resolution.
    #[test]
    fn execution_pin_distinguishes_full_partial_and_auto() {
        let full = execution_pin(&[
            "explore".into(),
            "product-process-profile:bench@7".into(),
            "product-process-deployment:deepseek@3".into(),
        ]).unwrap().expect("a full pin");
        assert_eq!(full.profile_id, "bench");
        assert_eq!(full.profile_version, 7);
        assert_eq!(full.deployment, Some(("deepseek".into(), 3)));

        let partial = execution_pin(&["product-process-profile:bench@7".into()]).unwrap().expect("a partial pin");
        assert_eq!((partial.profile_id.as_str(), partial.profile_version, partial.deployment), ("bench", 7, None));

        assert!(execution_pin(&["explore".into()]).unwrap().is_none(), "no pin is Auto Resolution");
    }

    /// REQ-ECI-001: Full Pin keeps only the pinned deployment and the runtime
    /// that names it; Partial Pin fixes the profile but keeps the assignment's
    /// deployment; Auto Resolution keeps the whole catalog.
    #[test]
    fn full_partial_and_auto_pins_restrict_the_catalog_as_decided() {
        let profile = |id: &str| agent_controller_core::AgentProfile { unready_reason: None,
            id: id.into(), version: if id == "bench" { 7 } else { 1 }, ready: true,
            capabilities: vec!["coding".into()], allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 1, escalation_depth: 0, advisor_consultations_per_attempt: 0,
            max_model_rounds: 32, max_tool_calls: 256,
            budget_source: agent_controller_core::ProfileBudgetSource::Profile,
            process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 30, max_model_limit_wait_seconds: 3600, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let deployment = |id: &str| agent_controller_core::ModelDeployment {
            id: id.into(), version: 1, provider: "openai-compatible".into(), model_id: "m".into(),
            base_url: "http://model/v1".into(), compatibility_profile: "ollama-json-content-v1".into(),
            credential_ref: agent_controller_core::SecretRef { store: "kubernetes".into(), name: "k".into(), version: None },
            skills: None, history: None, masking: None, input_budget: None, command_output: None,
            capabilities: Vec::new(), ready: true, unready_reason: None, max_concurrency: 1, request_timeout_seconds: None,
        };
        let runtime = |deployment_id: &str| agent_controller_core::ProfileRuntime {
            profile_id: "bench".into(), profile_version: 7, role: agent_controller_core::ProfileRole::Coding,
            organization_id: None, deployment_id: deployment_id.into(), deployment_version: 1,
            priority: 1, max_concurrency: 1, allowed_networks: Vec::new(),
        };
        let mut catalog = agent_controller_core::DispatchCatalog {
            profiles: vec![profile("bench"), profile("other")],
            deployments: vec![deployment("d1"), deployment("d2")],
            runtimes: vec![runtime("d1"), runtime("d2")],
            ..Default::default()
        };
        // AC-05: an older profile version with advisor ON must not replace the
        // pinned v7 with advisor OFF.
        let mut advisor_on = profile("bench");
        advisor_on.version = 6;
        advisor_on.advisor_consultations_per_attempt = 1;
        advisor_on.advisor_deployment = Some("strong-advisor".into());
        catalog.profiles.push(advisor_on);

        let full = catalog_for_task(&catalog, &[
            "product-process-profile:bench@7".into(),
            "product-process-deployment:d2@1".into(),
        ]).unwrap();
        assert_eq!(full.profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["bench"]);
        assert_eq!(full.profiles[0].version, 7);
        assert_eq!(full.profiles[0].advisor_consultations_per_attempt, 0, "the pinned profile keeps advisor OFF");
        assert_eq!(full.deployments.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), vec!["d2"]);
        assert_eq!(full.runtimes.iter().map(|r| r.deployment_id.as_str()).collect::<Vec<_>>(), vec!["d2"]);

        let partial = catalog_for_task(&catalog, &["product-process-profile:bench@7".into()]).unwrap();
        assert_eq!(partial.deployments.len(), 2, "Partial Pin leaves the deployment to the existing resolver");
        assert_eq!(partial.runtimes.len(), 2);

        let auto = catalog_for_task(&catalog, &["coding".into()]).unwrap();
        assert_eq!(auto.profiles.len(), 3, "Auto Resolution keeps the whole catalog");

        for candidate in &mut catalog.profiles {
            if candidate.id == "bench" && candidate.version == 7 {
                candidate.allowed_tools = vec!["apply_review_fix".into()];
            } else {
                candidate.allowed_tools = vec!["*".into()];
            }
        }
        let fix = catalog_for_task(&catalog, &["coding".into(), "ai-review-fix".into()]).unwrap();
        assert_eq!(fix.profiles.iter().map(|p| (p.id.as_str(), p.version)).collect::<Vec<_>>(), vec![("bench", 7)]);
    }

    /// REQ-ECI-001: a malformed, zero-version, duplicate or orphan deployment
    /// pin blocks dispatch instead of being ignored or resolved by fallback.
    #[test]
    fn a_malformed_or_ambiguous_execution_pin_is_rejected() {
        for tags in [
            vec!["product-process-profile:bench".to_string()],
            vec!["product-process-profile:bench@0".to_string()],
            vec!["product-process-profile:@7".to_string()],
            vec!["product-process-profile:bench@7".to_string(), "product-process-profile:other@1".to_string()],
            vec!["product-process-deployment:deepseek@3".to_string()],
            vec!["product-process-profile:bench@7".to_string(), "product-process-deployment:deepseek".to_string()],
            vec!["product-process-profile:bench@7".to_string(), "product-process-deployment:a@1".to_string(), "product-process-deployment:b@2".to_string()],
        ] {
            assert!(execution_pin(&tags).is_err(), "must reject {tags:?}");
        }
    }

    fn status(source: CatalogSource, error: Option<&str>) -> CatalogStatus {
        CatalogStatus { source, etag: Some("\"e\"".into()), age: Some(Duration::from_secs(1)), error: error.map(str::to_owned) }
    }

    fn pin(profile: (&str, u32), deployment: Option<(&str, u32)>) -> ExecutionPin {
        ExecutionPin {
            profile_id: profile.0.into(),
            profile_version: profile.1,
            deployment: deployment.map(|(id, version)| (id.into(), version)),
        }
    }

    fn pinned_catalog() -> agent_controller_core::DispatchCatalog {
        let profile = |ready: bool| agent_controller_core::AgentProfile { unready_reason: None,
            id: "bench".into(), version: 7, ready, capabilities: vec!["coding".into()], allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 1, escalation_depth: 0, advisor_consultations_per_attempt: 0,
            max_model_rounds: 32, max_tool_calls: 256,
            budget_source: agent_controller_core::ProfileBudgetSource::Profile,
            process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 30, max_model_limit_wait_seconds: 3600, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let deployment = |id: &str, ready: bool| agent_controller_core::ModelDeployment {
            id: id.into(), version: 1, provider: "openai-compatible".into(), model_id: "m".into(),
            base_url: "http://model/v1".into(), compatibility_profile: "ollama-json-content-v1".into(),
            credential_ref: agent_controller_core::SecretRef { store: "kubernetes".into(), name: "k".into(), version: None },
            skills: None, history: None, masking: None, input_budget: None, command_output: None,
            capabilities: Vec::new(), ready, unready_reason: None, max_concurrency: 1, request_timeout_seconds: None,
        };
        let runtime = |deployment_id: &str| agent_controller_core::ProfileRuntime {
            profile_id: "bench".into(), profile_version: 7, role: agent_controller_core::ProfileRole::Coding,
            organization_id: None, deployment_id: deployment_id.into(), deployment_version: 1,
            priority: 1, max_concurrency: 1, allowed_networks: Vec::new(),
        };
        agent_controller_core::DispatchCatalog {
            profiles: vec![profile(true)],
            deployments: vec![deployment("d1", true), deployment("d2", true), deployment("disabled", false)],
            runtimes: vec![runtime("d1"), runtime("d2")],
            ..Default::default()
        }
    }

    /// REQ-ECI-002: only a platform-confirmed catalog may run a pinned task; a
    /// bootstrap or last-good snapshot fails closed. Unpinned tasks keep their
    /// old automatic resolution from any catalog.
    #[test]
    fn a_pinned_task_requires_a_confirmed_catalog_while_auto_resolution_does_not() {
        let full = pin(("bench", 7), Some(("d2", 1)));
        assert!(pinned_dispatch_block(&status(CatalogSource::Env, None), Some(&full)).is_some());
        assert!(pinned_dispatch_block(&status(CatalogSource::LastGood, Some("down")), Some(&full)).is_some());
        assert!(pinned_dispatch_block(&status(CatalogSource::Platform, None), Some(&full)).is_none());
        assert!(pinned_dispatch_block(&status(CatalogSource::Platform, Some("stale")), Some(&full)).is_some());
        for source in [CatalogSource::Env, CatalogSource::LastGood, CatalogSource::Platform] {
            assert!(pinned_dispatch_block(&status(source, Some("down")), None).is_none(), "{source:?}");
        }
    }

    /// REQ-ECI-002: the pinned profile and deployment must be present, ready
    /// and linked by the runtime; each failure names what was expected.
    #[test]
    fn unavailable_or_unlinked_pinned_components_are_reported() {
        let catalog = pinned_catalog();
        assert!(pin_catalog_violation(&catalog, Some(&pin(("bench", 7), Some(("d2", 1))))).is_none());
        assert!(pin_catalog_violation(&catalog, Some(&pin(("bench", 7), None))).is_none(), "Partial Pin needs only the profile and a runtime");

        let missing_profile = pin_catalog_violation(&catalog, Some(&pin(("missing", 1), None))).unwrap();
        assert!(missing_profile.contains("missing@1"), "{missing_profile}");

        let missing_deployment = pin_catalog_violation(&catalog, Some(&pin(("bench", 7), Some(("nope", 1))))).unwrap();
        assert!(missing_deployment.contains("nope@1"), "{missing_deployment}");

        let disabled = pin_catalog_violation(&catalog, Some(&pin(("bench", 7), Some(("disabled", 1))))).unwrap();
        assert!(disabled.contains("not ready"), "{disabled}");

        let mut unlinked = catalog.clone();
        unlinked.runtimes.retain(|runtime| runtime.deployment_id != "d1");
        let unlinked = pin_catalog_violation(&unlinked, Some(&pin(("bench", 7), Some(("d1", 1))))).unwrap();
        assert!(unlinked.contains("no runtime assignment"), "{unlinked}");
    }

    /// REQ-ECI-001: a Full Pin written with a real deployment UUID is parsed
    /// as-is and resolves exactly that deployment; an unknown one is refused.
    #[test]
    fn a_uuid_deployment_pin_resolves_exactly_its_deployment_and_refuses_an_unknown_one() {
        let deployment_id = "35d1dfe1-facc-47f8-9bf3-1e8db708fbbd";
        let profile_id = "bench-calib-coding";
        let deployment_pin = format!("product-process-deployment:{deployment_id}@2");
        assert_eq!(deployment_pin.chars().count(), 65);
        let parsed = execution_pin(&[format!("product-process-profile:{profile_id}@1"), deployment_pin]).unwrap().expect("the full pin parses");
        assert_eq!(parsed.deployment, Some((deployment_id.to_string(), 2)));

        let mut catalog = pinned_catalog();
        catalog.profiles[0].id = profile_id.into();
        catalog.profiles[0].version = 1;
        for runtime in &mut catalog.runtimes {
            if runtime.deployment_id == "d1" {
                runtime.profile_id = profile_id.into();
                runtime.profile_version = 1;
                runtime.deployment_id = deployment_id.into();
                runtime.deployment_version = 2;
            }
        }
        for deployment in &mut catalog.deployments {
            if deployment.id == "d1" {
                deployment.id = deployment_id.into();
                deployment.version = 2;
            }
        }
        assert!(pin_catalog_violation(&catalog, Some(&parsed)).is_none(), "the pinned deployment is available");

        let mut unknown = parsed.clone();
        unknown.deployment = Some(("00000000-0000-0000-0000-000000000000".into(), 2));
        assert!(pin_catalog_violation(&catalog, Some(&unknown)).is_some(), "an unknown deployment pin is still refused");
    }

    /// REQ-ECI-003: a selection that differs from the pin is refused before it
    /// is persisted or turned into a Job.
    #[test]
    fn a_selection_that_differs_from_the_pin_is_refused() {
        let catalog = pinned_catalog();
        let selection = agent_controller_core::DispatchSelection {
            profile: catalog.profiles[0].clone(),
            runtime: catalog.runtimes[0].clone(),
            deployment: catalog.deployments[1].clone(),
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        assert!(selection_matches_pin(&selection, Some(&pin(("bench", 7), Some(("d2", 1))))).is_ok());

        let wrong_deployment = selection_matches_pin(&selection, Some(&pin(("bench", 7), Some(("d1", 1))))).unwrap_err();
        assert!(wrong_deployment.contains("pinned deployment d1@1"), "{wrong_deployment}");

        let wrong_profile = selection_matches_pin(&selection, Some(&pin(("other", 1), None))).unwrap_err();
        assert!(wrong_profile.contains("pinned profile other@1"), "{wrong_profile}");
    }
}

fn dispatch_explanation(
    selection: &agent_controller_core::DispatchSelection,
    role: agent_controller_core::ProfileRole,
) -> serde_json::Value {
    serde_json::json!({
        "role": role,
        "selected": {
            "profile_id": selection.profile.id,
            "profile_version": selection.profile.version,
            "deployment_id": selection.deployment.id,
            "deployment_version": selection.deployment.version,
            "model_id": selection.deployment.model_id,
            // managed-agent-operability 6.11 (REQ-MAR-014): the attempt's effective budget travels with the
            // selection, so the task's `dispatched` history and the start-diagnostics catalog snapshot show
            // the numbers a run will stop at and where they came from, never an unlabelled default.
            "max_model_rounds": selection.profile.max_model_rounds,
            "max_tool_calls": selection.profile.max_tool_calls,
            "budget_source": selection.profile.budget_source,
        },
        "excluded_candidates": selection.excluded,
        "unmatched_optional_hints": selection.unmatched_optional_capabilities,
    })
}

/// REQ-ACI-018/020: the process a coding run walks, as the worker receives it. A chain that already holds
/// its pinned document (`pinned`, kept by the platform when the first attempt was reserved) walks that one,
/// whatever the catalog holds now; a chain with none yet takes the catalog's document the profile names, or
/// the built-in default. Other roles walk no process.
fn process_for_run(
    catalog: &agent_controller_core::DispatchCatalog,
    profile: &agent_controller_core::AgentProfile,
    role: agent_controller_core::ProfileRole,
    pinned: Option<&serde_json::Value>,
) -> anyhow::Result<Option<String>> {
    if role != agent_controller_core::ProfileRole::Coding {
        return Ok(None);
    }
    if let Some(pinned) = pinned {
        let process: agent_controller_core::ProcessDefinition = serde_json::from_value(pinned.clone())
            .map_err(|error| anyhow::anyhow!("the chain's pinned process definition is unreadable: {error}"))?;
        return Ok(Some(serde_json::to_string(&process)?));
    }
    Ok(Some(serde_json::to_string(&*catalog.process_for(profile))?))
}

/// REQ-ACI-016: the deployment that advises a coding run -- the one the profile names, when it is in the
/// catalog and ready, and the profile allows at least one consultation. A name the catalog does not hold
/// gives no advisor (the worker then refuses every consultation visibly) rather than another model.
fn advisor_for_run(
    catalog: &agent_controller_core::DispatchCatalog,
    profile: &agent_controller_core::AgentProfile,
    role: agent_controller_core::ProfileRole,
) -> Option<agent_controller_core::ModelDeployment> {
    if role != agent_controller_core::ProfileRole::Coding || profile.advisor_consultations_per_attempt == 0 {
        return None;
    }
    let slug = profile.advisor_deployment.as_deref().filter(|slug| !slug.is_empty())?;
    catalog.deployments.iter().find(|deployment| deployment.id == slug && deployment.ready).cloned()
}

fn worker_mode_for(role: agent_controller_core::ProfileRole) -> &'static str {
    match role {
        agent_controller_core::ProfileRole::Coding => "coding",
        agent_controller_core::ProfileRole::Explore => "explore",
        agent_controller_core::ProfileRole::Propose => "propose",
        agent_controller_core::ProfileRole::Reviewer => "review",
        agent_controller_core::ProfileRole::Supervisor => "review",
    }
}

fn job_manifest(spec: &agent_controller_core::ManagedJobSpec) -> DynamicObject {
    job_manifest_with_secret(spec, "")
}

fn job_manifest_for_run(
    spec: &agent_controller_core::ManagedJobSpec,
    secret_name: &str,
    repo_id: &str,
    run_id: &str,
    task_id: &str,
    repository_change_id: &str,
    worker_config: &ManagedWorkerConfig,
) -> DynamicObject {
    let mut body = job_manifest_with_secret(spec, secret_name);
    let run_label = label_value(run_id);
    let labels = body.metadata.labels.get_or_insert_with(Default::default);
    labels.insert("platform.example/managed-run".into(), run_label.clone());
    labels.insert("platform.example/managed-task".into(), label_value(task_id));
    labels.insert(
        "platform.example/managed-repo".into(),
        label_value(repo_id),
    );
    body.data["spec"]["template"]["metadata"]["labels"]
        .as_object_mut()
        .expect("managed Job pod labels are an object")
        .insert(
            "platform.example/managed-run".into(),
            serde_json::json!(run_label),
        );
    body.data["spec"]["template"]["spec"]["containers"][0]["env"] =
        serde_json::json!([
            {"name": "AGENT_WORKER_PLATFORM_URL", "value": worker_config.platform_url},
            {"name": "AGENT_WORKER_REPOSITORY_ID", "value": repo_id},
            {"name": "AGENT_WORKER_AGENT_RUN_ID", "value": run_id},
            {"name": "AGENT_WORKER_TASK_ID", "value": task_id},
            {"name": "AGENT_WORKER_REPOSITORY_CHANGE_ID", "value": repository_change_id},
            {
                "name": "AGENT_WORKER_PLATFORM_TOKEN",
                "valueFrom": {"secretKeyRef": {"name": secret_name, "key": "token"}}
            },
            {"name": "AGENT_WORKER_REPOSITORY_URL", "value": worker_config.repository_url},
            {"name": "AGENT_WORKER_BASE_REF", "value": worker_config.base_ref},
            {"name": "AGENT_WORKER_PUBLISH_BASE_REF", "value": worker_config.publish_base_ref},
            {"name": "AGENT_WORKER_REVIEW_FIX", "value": worker_config.review_fix.as_ref().map(|fix| serde_json::json!(fix).to_string()).unwrap_or_default()},
            {"name": "AGENT_WORKER_WORKSPACE", "value": "/workspace"},
            {"name": "AGENT_WORKER_MODEL_URL", "value": worker_config.model_url},
            {"name": "AGENT_WORKER_MODEL_ID", "value": worker_config.model_id},
            {"name": "AGENT_WORKER_MODEL_TOOL_CALL_MODE", "value": worker_config.model_tool_call_mode},
            {"name": "AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS", "value": worker_config.model_request_timeout_seconds.to_string()},
            {"name": "AGENT_WORKER_MAX_MODEL_ROUNDS", "value": worker_config.max_model_rounds.to_string()},
            {"name": "AGENT_WORKER_MAX_TOOL_CALLS", "value": worker_config.max_tool_calls.to_string()},
            {"name": "AGENT_WORKER_SKILLS", "value": worker_config.skills},
            // Kubernetes expands $(VAR) in env values. Catalog text must arrive literally.
            {"name": "AGENT_WORKER_STAGE_SKILLSETS", "value": worker_config.stage_skillsets.as_deref().map(|value| value.replace('$', "$$"))},
            {"name": "AGENT_WORKER_REVIEW_INSTRUCTIONS", "value": worker_config.review_instructions.replace('$', "$$")},
            {"name": "AGENT_WORKER_HISTORY_MAX_CHARS", "value": worker_config.history_max_chars.map(|n| n.to_string())},
            {"name": "AGENT_WORKER_MASKING", "value": worker_config.masking},
            {"name": "AGENT_WORKER_INPUT_BUDGET", "value": worker_config.input_budget},
            {"name": "AGENT_WORKER_COMMAND_OUTPUT", "value": worker_config.command_output},
            {"name": "AGENT_WORKER_VALIDATION_IMAGE", "value": worker_config.validation_image},
            {"name": "AGENT_WORKER_EVIDENCE_TEST_COMMAND", "value": worker_config.evidence_test_command},
            {"name": "AGENT_WORKER_PROCESS", "value": worker_config.process},
            {"name": "AGENT_WORKER_MODE", "value": worker_config.worker_mode},
            {
                "name": "AGENT_WORKER_MODEL_API_KEY",
                "valueFrom": {
                    "secretKeyRef": {
                        "name": worker_config.model_secret_name,
                        "key": worker_config.model_secret_key
                    }
                }
            },
            {"name": "AGENT_WORKER_TASK_PROMPT", "value": worker_config.task_prompt},
            {"name": "AGENT_WORKER_CHECK_COMMAND", "value": worker_config.check_command},
            {"name": "AGENT_WORKER_COMPILE_CHECK_COMMAND", "value": worker_config.compile_check_command},
            {"name": "AGENT_WORKER_ALLOWED_COMMANDS", "value": worker_config.allowed_commands},
            {
                "name": "AGENT_WORKER_COMMAND_TIMEOUT_SECONDS",
                "value": worker_config.command_timeout_seconds
            },
            {"name": "AGENT_WORKER_COMMAND_HARD_CAP_SECONDS", "value": worker_config.command_hard_cap_seconds},
            {"name": "AGENT_WORKER_TLS_INSECURE", "value": worker_config.tls_insecure}
        ]);
    // Harness limits are operational settings of the stand: forward the ones
    // the controller deployment names, so changing a ConfigMap value changes
    // every worker Job without rebuilding the image.
    let worker_limit_env = [
        "AGENT_WORKER_MAX_TOOL_OUTPUT_BYTES",
        "AGENT_WORKER_MAX_FAILURE_EVIDENCE_BYTES",
        "AGENT_WORKER_MAX_PROCESS_STATE_BYTES",
        "AGENT_WORKER_MAX_MODEL_ROUNDS_CAP",
        "AGENT_WORKER_MAX_RESET_WAIT_SECONDS",
        "AGENT_WORKER_INPUT_KEPT_RECENT_ROUNDS",
        "AGENT_WORKER_SEARCH_PATTERN_MAX_CHARS",
        "AGENT_WORKER_SEARCH_LINES_PER_FILE",
        "AGENT_WORKER_SEARCH_MAX_MATCHES",
        "AGENT_WORKER_SEARCH_LINE_MAX_CHARS",
        "AGENT_WORKER_RELAYED_STRING_CHARS",
        "AGENT_WORKER_READ_WHOLE_FILE_BYTES",
        "AGENT_WORKER_READ_RANGE_MAX_LINES",
        "AGENT_WORKER_WRITE_TEST_ROUND_NOTICES",
    ];
    if let Some(env) = body.data["spec"]["template"]["spec"]["containers"][0]["env"].as_array_mut() {
        for name in worker_limit_env {
            if let Ok(value) = std::env::var(name) {
                env.push(serde_json::json!({"name": name, "value": value}));
            }
        }
    }
    if let Some(mode) = &worker_config.gateway_mode {
        // The worker of an enforce run neither admits nor reports: the gateway does both (REQ-MGW-008).
        body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array")
            .push(serde_json::json!({"name": "AGENT_WORKER_GATEWAY_MODE", "value": mode}));
    }
    if let Some(advisor) = &worker_config.advisor {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.push(serde_json::json!({"name": "AGENT_WORKER_ADVISOR_DEPLOYMENT_ID", "value": advisor.deployment_catalog_entity_id}));
        env.push(serde_json::json!({"name": "AGENT_WORKER_ADVISOR_MODEL_URL", "value": advisor.model_url}));
        env.push(serde_json::json!({"name": "AGENT_WORKER_ADVISOR_MODEL_ID", "value": advisor.model_id}));
        env.push(serde_json::json!({"name": "AGENT_WORKER_ADVISOR_REQUEST_TIMEOUT_SECONDS", "value": advisor.request_timeout_seconds.to_string()}));
        env.push(serde_json::json!({
            "name": "AGENT_WORKER_ADVISOR_API_KEY",
            "valueFrom": {"secretKeyRef": {"name": advisor.secret_name, "key": advisor.secret_key}}
        }));
    }
    if worker_config.skills.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_SKILLS");
    }
    if worker_config.stage_skillsets.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_STAGE_SKILLSETS");
    }
    if worker_config.history_max_chars.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_HISTORY_MAX_CHARS");
    }
    if worker_config.masking.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_MASKING");
    }
    if worker_config.input_budget.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_INPUT_BUDGET");
    }
    if worker_config.command_hard_cap_seconds.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_COMMAND_HARD_CAP_SECONDS");
    }
    if worker_config.command_output.is_none() {
        let env = body.data["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array_mut()
            .expect("managed Job environment is an array");
        env.retain(|entry| entry["name"] != "AGENT_WORKER_COMMAND_OUTPUT");
    }
    // An unset optional variable is left out, so the worker's own default applies.
    body.data["spec"]["template"]["spec"]["containers"][0]["env"]
        .as_array_mut()
        .expect("managed Job environment is an array")
        .retain(|entry| !(entry["value"].is_null() && matches!(entry["name"].as_str(), Some("AGENT_WORKER_VALIDATION_IMAGE" | "AGENT_WORKER_EVIDENCE_TEST_COMMAND" | "AGENT_WORKER_PROCESS"))));
    if let (Ok(repositories), Ok(image)) = (
        std::env::var("APP_WORKER_TEST_POSTGRES_REPOSITORIES"),
        std::env::var("APP_WORKER_TEST_POSTGRES_IMAGE"),
    ) && repositories.split(',').any(|id| id.trim() == repo_id)
    {
        if image.rsplit_once("@sha256:").is_some_and(|(name, digest)| {
            !name.is_empty() && digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            add_test_postgres(&mut body.data["spec"]["template"]["spec"], &image);
        } else {
            tracing::error!("APP_WORKER_TEST_POSTGRES_IMAGE must be pinned by SHA-256 digest");
        }
    }
    if let Some(deployment) = &worker_config.deployment_trace {
        body.metadata
            .annotations
            .get_or_insert_with(Default::default)
            .insert("platform.example/model-deployment".into(), deployment.clone());
    }
    body.metadata
        .annotations
        .get_or_insert_with(Default::default)
        .insert(
            "platform.example/skills-profile".into(),
            worker_config.skills.clone().unwrap_or_else(|| "none".into()),
        );
    body
}

fn add_test_postgres(pod: &mut serde_json::Value, image: &str) {
    let security = serde_json::json!({
        "runAsNonRoot": true, "runAsUser": 999, "runAsGroup": 999,
        "allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true,
        "capabilities": {"drop": ["ALL"]}
    });
    pod["securityContext"]["fsGroup"] = serde_json::json!(999);
    pod["volumes"].as_array_mut().expect("managed Job volumes").push(serde_json::json!({
        "name": "test-postgres", "emptyDir": {"sizeLimit": "2Gi"}
    }));
    pod["initContainers"] = serde_json::json!([
        {
            "name": "test-postgres", "image": image, "restartPolicy": "Always",
            "securityContext": security,
            "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "1", "memory": "512Mi"}},
            "volumeMounts": [{"name": "test-postgres", "mountPath": "/tmp"}],
            "command": ["sh", "-ec", "if [ ! -s /tmp/data/PG_VERSION ]; then initdb -D /tmp/data -U validation --auth=trust --no-locale; fi; exec postgres -D /tmp/data -c listen_addresses=127.0.0.1 -c unix_socket_directories=/tmp"],
            "startupProbe": {"exec": {"command": ["pg_isready", "-h", "127.0.0.1", "-U", "validation"]}, "periodSeconds": 2, "failureThreshold": 30}
        },
        {
            "name": "test-postgres-preflight", "image": image, "securityContext": security,
            "command": ["timeout", "15s", "psql", "-X", "-h", "127.0.0.1", "-U", "validation", "-d", "postgres", "-v", "ON_ERROR_STOP=1",
                "-c", "BEGIN; CREATE EXTENSION vector; CREATE EXTENSION ltree; ROLLBACK;"]
        }
    ]);
    pod["containers"][0]["env"].as_array_mut().expect("managed Job environment").push(serde_json::json!({
        "name": "TEST_PG_MAINTENANCE_URL", "value": "postgres://validation@127.0.0.1:5432/postgres"
    }));
}

fn job_manifest_with_secret(
    spec: &agent_controller_core::ManagedJobSpec,
    secret_name: &str,
) -> DynamicObject {
    job_manifest_with_recovery_context(spec, secret_name, None)
}

fn job_manifest_with_recovery(
    spec: &agent_controller_core::ManagedJobSpec,
    secret_name: &str,
    recovery: &ResumedAgentRun,
    worker_config: &ManagedWorkerConfig,
) -> DynamicObject {
    let mut body = job_manifest_for_run(
        spec,
        secret_name,
        &recovery.repo_id,
        &recovery.run_id,
        &recovery.task_id,
        &recovery.repository_change_id,
        worker_config,
    );
    let labels = body.metadata.labels.get_or_insert_with(Default::default);
    labels.insert("platform.example/recovery-run".into(), label_value(&recovery.run_id));
    labels.insert("platform.example/checkpoint".into(), label_value(&recovery.checkpoint_id));
    labels.insert("platform.example/recovery-repo".into(), label_value(&recovery.repo_id));
    body
}

fn job_manifest_with_recovery_context(
    spec: &agent_controller_core::ManagedJobSpec,
    secret_name: &str,
    recovery: Option<(&ResumedAgentRun, &str)>,
) -> DynamicObject {
    let mut pod_spec = serde_json::json!({
        "restartPolicy": "Never",
        "serviceAccountName": spec.service_account,
        "automountServiceAccountToken": false,
        "securityContext": {"runAsNonRoot": true},
        "volumes": [{"name": "workspace", "emptyDir": {}}],
        "containers": [{
            "name": "agent",
            "image": spec.image_digest,
            "imagePullPolicy": "IfNotPresent",
            "securityContext": {"allowPrivilegeEscalation": false, "readOnlyRootFilesystem": false},
            "resources": {
                "requests": {"cpu": spec.cpu_limit, "memory": spec.memory_limit},
                "limits": {"cpu": spec.cpu_limit, "memory": spec.memory_limit}
            },
            "volumeMounts": [{"name": "workspace", "mountPath": "/workspace"}],
        }],
    });
    if let Some(runtime_class) = &spec.runtime_class {
        pod_spec["runtimeClassName"] = serde_json::json!(runtime_class);
    }
    if !secret_name.is_empty() {
        let mut env = vec![serde_json::json!({
            "name": "PLATFORM_AGENT_TOKEN",
            "valueFrom": {"secretKeyRef": {"name": secret_name, "key": "token"}}
        })];
        if let Some((recovery, worker_platform_base_url)) = recovery {
            env.extend([
                serde_json::json!({"name": "PLATFORM_BASE_URL", "value": worker_platform_base_url}),
                serde_json::json!({"name": "PLATFORM_REPOSITORY_ID", "value": recovery.repo_id}),
                serde_json::json!({"name": "PLATFORM_AGENT_RUN_ID", "value": recovery.run_id}),
                serde_json::json!({"name": "PLATFORM_CHECKPOINT_ID", "value": recovery.checkpoint_id}),
                serde_json::json!({"name": "PLATFORM_WORKSPACE_REF", "value": recovery.workspace.ref_name}),
            ]);
        }
        pod_spec["containers"][0]["env"] = serde_json::Value::Array(env);
    }
    let mut labels = serde_json::json!({
        "app.kubernetes.io/name": "managed-agent",
        "platform.example/operation-key": label_value(&spec.operation_key),
    });
    if let Some((recovery, _)) = recovery {
        labels["platform.example/recovery-run"] = serde_json::json!(label_value(&recovery.run_id));
        labels["platform.example/checkpoint"] =
            serde_json::json!(label_value(&recovery.checkpoint_id));
        labels["platform.example/recovery-repo"] =
            serde_json::json!(label_value(&recovery.repo_id));
    }
    let mut job = serde_json::json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "name": spec.name,
            "labels": labels,
            "annotations": {"platform.example/operation-key": spec.operation_key}
        },
        "spec": {
            "parallelism": 1,
            "completions": 1,
            "backoffLimit": 0,
            "activeDeadlineSeconds": spec.deadline_seconds,
            "template": {"metadata": {"labels": {"app.kubernetes.io/name": "managed-agent"}}, "spec": pod_spec}
        }
    });
    if let Some(ttl) = job_ttl_from_env(&|name| std::env::var(name).ok()) {
        job["spec"]["ttlSecondsAfterFinished"] = serde_json::json!(ttl);
    }
    serde_json::from_value(job).expect("job manifest is constructed from a valid typed spec")
}

/// The chain goes to the server's retry decision after a failed run, and after a `verified_noop`, which
/// the worker reports as `completed` (REQ-ACI-022): the server judges it by the task's evidence, and
/// only it can tell a legitimate no-op from an attempt that did nothing.
fn continues_after_run(run: &AgentRunStatusResponse) -> bool {
    match run.outcome.as_deref() {
        Some("failed") => run.status == "failed",
        Some("verified_noop") => matches!(run.status.as_str(), "failed" | "completed"),
        _ => false,
    }
}

fn is_terminal_agent_run(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled" | "timed_out")
}

fn observed_job(job: DynamicObject) -> anyhow::Result<agent_controller_core::ObservedJob> {
    let operation_key = job
        .annotations()
        .get("platform.example/operation-key")
        .or_else(|| job.labels().get("platform.example/operation-key"))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Job has no operation-key label"))?;
    let phase = job
        .data
        .get("status")
        .and_then(|status| {
            status
                .get("active")
                .and_then(serde_json::Value::as_i64)
                .map(|_| agent_controller_core::JobPhase::Running)
        })
        .or_else(|| {
            job.data.get("status").and_then(|status| {
                status
                    .get("succeeded")
                    .and_then(serde_json::Value::as_i64)
                    .map(|_| agent_controller_core::JobPhase::Succeeded)
            })
        })
        .or_else(|| {
            job.data.get("status").and_then(|status| {
                status
                    .get("failed")
                    .and_then(serde_json::Value::as_i64)
                    .map(|_| agent_controller_core::JobPhase::Failed)
            })
        })
        .unwrap_or(agent_controller_core::JobPhase::Pending);
    Ok(agent_controller_core::ObservedJob {
        name: job.name_any(),
        operation_key,
        phase,
    })
}

impl PlatformTaskClient {
    /// Builds a client only when both deployment secrets are present.
    pub fn from_env() -> Option<Self> {
        let base_url = std::env::var("APP_PLATFORM_BASE_URL").ok()?;
        let bearer_token = std::env::var("APP_AGENT_CONTROLLER_TOKEN").ok()?;
        if base_url.trim().is_empty() || bearer_token.trim().is_empty() {
            return None;
        }
        let mut builder = reqwest::Client::builder();
        if std::env::var("APP_PLATFORM_INSECURE_TLS").is_ok_and(|value| value == "true") {
            builder = builder.danger_accept_invalid_certs(true);
        }
        let http = builder.build().ok()?;
        Some(Self {
            http,
            base_url: base_url.trim_end_matches('/').into(),
            bearer_token,
            intent_leases: Arc::new(Mutex::new(std::collections::HashMap::new())),
        })
    }

    /// A client for a given platform, for callers that do not read the environment.
    pub fn new(base_url: &str, bearer_token: &str) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder().build()?,
            base_url: base_url.trim_end_matches('/').into(),
            bearer_token: bearer_token.into(),
            intent_leases: Arc::new(Mutex::new(std::collections::HashMap::new())),
        })
    }

    /// The organization a repository belongs to. Dispatch needs it to apply
    /// organization-scoped profile assignments; it was passed as `None`, so an
    /// organization rule could never match. `None` is a repository outside any
    /// organization.
    pub async fn repository_org_id(&self, repo_id: &str) -> anyhow::Result<Option<String>> {
        let response = self.http.get(format!("{}/repos/{repo_id}", self.base_url)).basic_auth("git", Some(&self.bearer_token)).send().await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform repository lookup returned HTTP {status}");
        }
        let body: serde_json::Value = response.json().await?;
        Ok(body.get("org_id").and_then(serde_json::Value::as_str).map(str::to_owned))
    }

    /// REQ-ARI-008: the credentials of the registry of the image the run's profile runs, for one live run. `None` when that registry holds none
    /// (anonymous): the Job then gets no pull secret. The password is not logged and an error carries the status only.
    pub async fn registry_pull_credential(&self, repo_id: &str, run_id: &str) -> anyhow::Result<Option<RegistryPullCredential>> {
        let response = self
            .http
            .post(format!("{}/repos/{repo_id}/agent-runs/{run_id}/registry-pull-credential", self.base_url))
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({}))
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if !status.is_success() {
            anyhow::bail!("platform refused the registry credentials of the image of run {run_id}: HTTP {status}");
        }
        let credential = response.json::<RegistryPullCredential>().await.map_err(|_| anyhow::anyhow!("platform registry credential response for run {run_id} is not readable"))?;
        Ok(Some(credential))
    }

    /// Where a worker clones the repository of `repo_id` from, and which branch (task: the coding agent works on the
    /// repository of its task, not on the one in the controller's environment). The address is the platform address the
    /// worker reaches, plus the repository's path and `.git`; the branch is the repository's HEAD, `None` when it has none.
    pub async fn repository_checkout(&self, repo_id: &str, worker_platform_base_url: &str) -> anyhow::Result<RepositoryCheckout> {
        let url = format!("{}/repos/{repo_id}", self.base_url);
        let response = self.http.get(url).basic_auth("git", Some(&self.bearer_token)).send().await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform could not tell the repository {repo_id} to clone: HTTP {status}");
        }
        let body: serde_json::Value = response.json().await?;
        // `path` is the repository's own name; only `clone_path` (organization included) is a git address.
        let path = body["clone_path"].as_str().filter(|path| !path.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("platform answered no clone path for the repository {repo_id}"))?;
        Ok(RepositoryCheckout {
            clone_url: format!("{}/{}.git", worker_platform_base_url.trim_end_matches('/'), path.trim_matches('/')),
            base_ref: body["default_branch"].as_str().filter(|branch| !branch.trim().is_empty()).map(str::to_owned),
        })
    }

    /// Uses the platform's atomic claim endpoint; a conflict is a normal
    /// race with an external worker and is returned to the caller unchanged.
    pub async fn claim_task(&self, repo_id: &str, task_id: &str) -> anyhow::Result<ClaimedTask> {
        let url = format!("{}/repos/{repo_id}/tasks/{task_id}/claim", self.base_url);
        let response = self
            .http
            .post(url)
            // The REST mirror accepts PATs through Basic auth (`git:<PAT>`),
            // while the MCP transport uses Bearer for the same credential.
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({}))
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT {
            return Err(anyhow::Error::new(ClaimConflict));
        }
        if !status.is_success() {
            anyhow::bail!("platform claim returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    pub async fn task_details(&self, repo_id: &str, task_id: &str) -> anyhow::Result<ClaimedTask> {
        let url = format!("{}/repos/{repo_id}/tasks/{task_id}", self.base_url);
        let response = self
            .http
            .get(url)
            .basic_auth("git", Some(&self.bearer_token))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform task read returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    async fn current_subject(&self) -> anyhow::Result<String> {
        let response = self.http.get(format!("{}/me", self.base_url))
            .basic_auth("git", Some(&self.bearer_token))
            .send().await?;
        let status = response.status();
        if !status.is_success() { anyhow::bail!("platform identity lookup returned HTTP {status}"); }
        let body: serde_json::Value = response.json().await?;
        body.get("subject").and_then(serde_json::Value::as_str).map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("platform identity response has no subject"))
    }

    pub async fn task_status(&self, repo_id: &str, task_id: &str) -> anyhow::Result<String> {
        Ok(self.task_details(repo_id, task_id).await?.status)
    }


    pub async fn reserve_managed_intent(
        &self,
        plan: &agent_controller_core::DispatchPlan,
        profile: &agent_controller_core::AgentProfile,
        max_concurrency: u32,
        selection_explanation: &serde_json::Value,
        process: Option<&str>,
        deployment_id: Option<&str>,
    ) -> anyhow::Result<ManagedJobIntent> {
        let process: Option<serde_json::Value> = process.map(serde_json::from_str).transpose()?;
        let url = format!("{}/repos/{}/managed-job-intents", self.base_url, plan.repo_id);
        let response = self.http.post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({
                "dedup_key": plan.operation_key,
                "task_id": plan.task_id,
                "profile_id": profile.id,
                "profile_version": profile.version,
                "max_concurrency": max_concurrency,
                "selection_explanation": selection_explanation,
                "process": process,
                // REQ-ACI-028: the deployment the intent runs on, so a pause of that deployment holds it back before its claim.
                "deployment_catalog_entity_id": deployment_id.and_then(|id| uuid::Uuid::parse_str(id).ok()),
            }))
            .send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT {
            // The platform's own words for a profile with no free slot; any other
            // conflict is a different problem and must not be waited on.
            let body = response.text().await.unwrap_or_default();
            if body.contains("at capacity") {
                return Err(anyhow::Error::new(ProfileAtCapacity));
            }
            anyhow::bail!("platform managed Job intent reserve returned HTTP {status}: {body}");
        }
        if !status.is_success() { anyhow::bail!("platform managed Job intent reserve returned HTTP {status}"); }
        Ok(response.json().await?)
    }

    async fn reconcile_product_process_pauses(&self, repo_id: &str) -> anyhow::Result<()> {
        let url = format!("{}/repos/{repo_id}/product-process-executions/pausing", self.base_url);
        let response = self.http.get(url).basic_auth("git", Some(&self.bearer_token)).send().await?;
        if !response.status().is_success() { anyhow::bail!("platform pausing-execution list returned HTTP {}", response.status()); }
        let executions: Vec<String> = response.json().await?;
        for execution_id in executions {
            let url = format!("{}/repos/{repo_id}/product-process-executions/{execution_id}/pause-confirmation", self.base_url);
            let response = self.http.post(url).basic_auth("git", Some(&self.bearer_token)).send().await?;
            if !response.status().is_success() { anyhow::bail!("platform pause confirmation returned HTTP {}", response.status()); }
        }
        Ok(())
    }

    async fn list_product_process_cancellation_work(&self) -> anyhow::Result<Vec<ProductProcessCancellationWork>> {
        let url = format!("{}/product-process-executions/cancelling-work", self.base_url);
        let response = self.http.get(url).basic_auth("git", Some(&self.bearer_token)).send().await?;
        if !response.status().is_success() { anyhow::bail!("platform cancelling-execution work list returned HTTP {}", response.status()); }
        Ok(response.json().await?)
    }

    async fn confirm_product_process_cancellation(&self, repo_id: &str, execution_id: &str) -> anyhow::Result<bool> {
        let url = format!("{}/repos/{repo_id}/product-process-executions/{execution_id}/cancellation-confirmation", self.base_url);
        let response = self.http.post(url).basic_auth("git", Some(&self.bearer_token)).send().await?;
        let status = response.status();
        if !status.is_success() { anyhow::bail!("platform cancellation confirmation returned HTTP {status}"); }
        Ok(response.json::<serde_json::Value>().await?.get("confirmed").and_then(serde_json::Value::as_bool).unwrap_or(false))
    }

    async fn list_managed_task_recoveries(&self) -> anyhow::Result<Vec<ManagedTaskRecoveryWork>> {
        let mut request = self.http.get(format!("{}/managed-task-recoveries/due", self.base_url))
            .basic_auth("git", Some(&self.bearer_token));
        if let Ok(credential) = std::env::var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL")
            && !credential.is_empty() { request = request.header("x-managed-agent-controller-credential", credential); }
        let response = request.send().await?;
        if !response.status().is_success() { anyhow::bail!("platform managed task recovery list returned HTTP {}", response.status()); }
        Ok(response.json().await?)
    }

    async fn set_managed_task_recovery_status(&self, work: &ManagedTaskRecoveryWork, status: &str) -> anyhow::Result<()> {
        let mut request = self.http.post(format!("{}/repos/{}/tasks/{}/recoveries/{}/status", self.base_url, work.repo_id, work.task_id, work.id))
            .basic_auth("git", Some(&self.bearer_token));
        if let Ok(credential) = std::env::var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL")
            && !credential.is_empty() { request = request.header("x-managed-agent-controller-credential", credential); }
        let response = request.json(&serde_json::json!({"status": status})).send().await?;
        if !response.status().is_success() { anyhow::bail!("platform managed task recovery status returned HTTP {}", response.status()); }
        Ok(())
    }

    async fn confirm_managed_task_recovery(&self, work: &ManagedTaskRecoveryWork) -> anyhow::Result<()> {
        let mut request = self.http.post(format!("{}/repos/{}/tasks/{}/recoveries/{}/confirmation", self.base_url, work.repo_id, work.task_id, work.id))
            .basic_auth("git", Some(&self.bearer_token));
        if let Ok(credential) = std::env::var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL")
            && !credential.is_empty() { request = request.header("x-managed-agent-controller-credential", credential); }
        let response = request.json(&serde_json::json!({})).send().await?;
        if !response.status().is_success() { anyhow::bail!("platform managed task recovery confirmation returned HTTP {}", response.status()); }
        Ok(())
    }

    pub async fn record_dispatch_evaluation(
        &self,
        repo_id: &str,
        task_id: &str,
        dedup_key: &str,
        state: &str,
        explanation: &serde_json::Value,
    ) -> anyhow::Result<()> {
        let url = format!("{}/repos/{repo_id}/tasks/{task_id}/dispatch-evaluation", self.base_url);
        let response = self.http.post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({
                "dedup_key": dedup_key,
                "state": state,
                "explanation": explanation,
            }))
            .send().await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform dispatch evaluation write returned HTTP {status}");
        }
        Ok(())
    }

    async fn record_start_diagnostic(&self, target: DiagnosticTarget<'_>, code: StartDiagnosticCode) -> anyhow::Result<()> {
        let request = StartDiagnosticRequest { operation_key: target.operation.into(), code, run_id: target.run.map(str::to_owned) };
        let response = self.http.post(format!("{}/repos/{}/tasks/{}/start-diagnostics", self.base_url, target.repo, target.task))
            .basic_auth("git", Some(&self.bearer_token)).timeout(Duration::from_secs(5)).json(&request).send().await?;
        if !response.status().is_success() { anyhow::bail!("platform diagnostic write returned HTTP {}", response.status()); }
        Ok(())
    }

    pub async fn update_managed_intent(
        &self,
        repo_id: &str,
        intent_id: &str,
        state: &str,
        run_id: Option<&str>,
        last_error: Option<&str>,
    ) -> anyhow::Result<ManagedJobIntent> {
        self.update_managed_intent_with_retry_at(repo_id, intent_id, state, run_id, last_error, None).await
    }

    pub async fn update_managed_intent_with_retry_at(
        &self,
        repo_id: &str,
        intent_id: &str,
        state: &str,
        run_id: Option<&str>,
        last_error: Option<&str>,
        retry_at: Option<&str>,
    ) -> anyhow::Result<ManagedJobIntent> {
        let guard = self
            .intent_leases
            .lock()
            .map_err(|_| anyhow::anyhow!("managed intent lease cache is poisoned"))?
            .get(intent_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("managed intent {intent_id} has no lease held by this controller"))?;
        let lease_owner = guard.lease_owner.as_deref().ok_or_else(|| anyhow::anyhow!("managed intent {intent_id} lease has expired"))?;
        let url = format!("{}/repos/{repo_id}/managed-job-intents/{intent_id}", self.base_url);
        let response = self.http.post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({
                "state": state,
                "run_id": run_id,
                "last_error": last_error,
                "retry_at": retry_at,
                "lease_owner": lease_owner,
                "expected_state": guard.state,
                "expected_run_id": guard.run_id,
            }))
            .send().await?;
        let status = response.status();
        if !status.is_success() { anyhow::bail!("platform managed Job intent update returned HTTP {status}"); }
        let updated: ManagedJobIntent = response.json().await?;
        let mut leases = self.intent_leases.lock().map_err(|_| anyhow::anyhow!("managed intent lease cache is poisoned"))?;
        if updated.lease_owner.is_some() {
            leases.insert(intent_id.to_owned(), updated.clone());
        } else {
            leases.remove(intent_id);
        }
        Ok(updated)
    }

    pub async fn acquire_managed_intent_lease(&self, intent: ManagedJobIntent) -> anyhow::Result<ManagedJobIntent> {
        let url = format!("{}/repos/{}/managed-job-intents/{}/lease", self.base_url, intent.repo_id, intent.id);
        let response = self.http.post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({"lease_owner": Uuid::new_v4()}))
            .send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT {
            anyhow::bail!("managed Job intent is already leased by another dispatch");
        }
        if !status.is_success() { anyhow::bail!("platform managed Job intent lease returned HTTP {status}"); }
        let leased: ManagedJobIntent = response.json().await?;
        self.intent_leases.lock()
            .map_err(|_| anyhow::anyhow!("managed intent lease cache is poisoned"))?
            .insert(leased.id.clone(), leased.clone());
        Ok(leased)
    }

    // Deliberate: the reservation carries the chain's whole decision to the platform, one argument per setting it sends.
    #[allow(clippy::too_many_arguments)]
    pub async fn reserve_managed_retry(
        &self,
        repo_id: &str,
        intent_id: &str,
        expected_run_id: &str,
        max_attempts: u32,
        escalation_depth: u32,
        escalation_profile: Option<(&str, u32, u32)>,
        provider_retry_delay_seconds: u32,
        model_limit_wait_seconds: u32,
    ) -> anyhow::Result<ManagedRetryReservation> {
        let url = format!("{}/repos/{repo_id}/managed-job-intents/{intent_id}/retry", self.base_url);
        let response = self.http.post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({
                "expected_run_id": expected_run_id,
                "max_attempts": max_attempts,
                "escalation_depth": escalation_depth,
                "provider_retry_delay_seconds": provider_retry_delay_seconds,
                "max_model_limit_wait_seconds": model_limit_wait_seconds,
                "escalation_profile": escalation_profile.map(|(profile_id, profile_version, max_attempts)| serde_json::json!({
                    "profile_id": profile_id, "profile_version": profile_version, "max_attempts": max_attempts
                }))
            }))
            .send().await?;
        let status = response.status();
        if !status.is_success() { anyhow::bail!("platform managed retry reservation returned HTTP {status}"); }
        Ok(response.json().await?)
    }

    pub async fn update_managed_retry(
        &self,
        repo_id: &str,
        retry_id: &str,
        state: &str,
        last_error: Option<&str>,
    ) -> anyhow::Result<ManagedJobRetry> {
        self.update_managed_retry_from(repo_id, retry_id, state, last_error, None).await
    }

    /// [`Self::update_managed_retry`] that applies only if the retry is still in `expected_state`. A replica that lost
    /// the race to create a retry's run reports from the state it saw, so its report cannot overwrite what the winner
    /// has since moved the retry to.
    pub async fn update_managed_retry_from(
        &self,
        repo_id: &str,
        retry_id: &str,
        state: &str,
        last_error: Option<&str>,
        expected_state: Option<&str>,
    ) -> anyhow::Result<ManagedJobRetry> {
        let url = format!("{}/repos/{repo_id}/managed-job-retries/{retry_id}", self.base_url);
        let response = self.http.post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({ "state": state, "last_error": last_error, "expected_state": expected_state }))
            .send().await?;
        let status = response.status();
        if !status.is_success() { anyhow::bail!("platform managed retry update returned HTTP {status}"); }
        Ok(response.json().await?)
    }

    pub async fn list_due_managed_retries(&self) -> anyhow::Result<Vec<ManagedJobRetry>> {
        let url = format!("{}/managed-job-retries/due", self.base_url);
        let response = self.http.get(url)
            .basic_auth("git", Some(&self.bearer_token))
            .send().await?;
        let status = response.status();
        if !status.is_success() { anyhow::bail!("platform due-managed-job-retries list returned HTTP {status}"); }
        Ok(response.json().await?)
    }

    /// Open tasks no intent was ever reserved for (REQ-STS-003): the task-status event that opened them found no profile, or was
    /// never handled, and the controller has nothing else to start from.
    pub async fn list_undispatched_tasks(&self) -> anyhow::Result<Vec<UndispatchedTask>> {
        let url = format!("{}/managed-job-intents/undispatched-tasks", self.base_url);
        let response = self.http.get(url).basic_auth("git", Some(&self.bearer_token)).send().await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform undispatched-tasks list returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    pub async fn list_due_managed_intents(&self) -> anyhow::Result<Vec<ManagedJobIntent>> {
        let url = format!("{}/managed-job-intents/due", self.base_url);
        let response = self
            .http
            .get(url)
            .basic_auth("git", Some(&self.bearer_token))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform due-managed-job-intents list returned HTTP {status}");
        }
        let intents: Vec<ManagedJobIntent> = response.json().await?;
        let mut leases = self.intent_leases.lock().map_err(|_| anyhow::anyhow!("managed intent lease cache is poisoned"))?;
        for intent in &intents {
            if intent.lease_owner.is_some() {
                leases.insert(intent.id.clone(), intent.clone());
            }
        }
        Ok(intents)
    }

    /// Requests a cold continuation through the platform-owned atomic resume
    /// boundary. The controller never claims the task itself and never mints
    /// a replacement grant; both ownership and fencing are decided by REST.
    /// HTTP 409 is returned as an error so the caller can record a normal
    /// duplicate/race outcome rather than retrying in a tight loop.
    pub async fn resume_checkpoint(
        &self,
        repo_id: &str,
        run_id: &str,
        checkpoint_id: &str,
    ) -> anyhow::Result<ResumedAgentRun> {
        let url = format!(
            "{}/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume",
            self.base_url
        );
        let response = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({}))
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT {
            // A completed external resume leaves the fence occupied. The
            // platform answers that retry with the existing continuation
            // payload (and a fresh grant) so the controller can still create
            // the managed Job; a true concurrent loser has no payload and
            // keeps the ordinary conflict.
            let bytes = response.bytes().await?;
            if let Ok(resumed) = serde_json::from_slice::<ResumedAgentRun>(&bytes)
                && !resumed.run_id.is_empty()
            {
                return Ok(resumed);
            }
            anyhow::bail!("platform checkpoint resume returned HTTP {status}");
        }
        if !status.is_success() {
            anyhow::bail!("platform checkpoint resume returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    async fn latest_published_checkpoint(
        &self,
        repo_id: &str,
        run_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let url = format!(
            "{}/repos/{repo_id}/agent-runs/{run_id}/checkpoints",
            self.base_url
        );
        let response = self
            .http
            .get(url)
            .basic_auth("git", Some(&self.bearer_token))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform checkpoint list returned HTTP {status}");
        }
        let checkpoints: Vec<CheckpointSummary> = response.json().await?;
        Ok(checkpoints
            .into_iter()
            .find(|checkpoint| checkpoint.state == "PUBLISHED")
            .map(|checkpoint| checkpoint.id))
    }

    async fn request_checkpoint_recovery(
        &self,
        repo_id: &str,
        run_id: &str,
        checkpoint_id: &str,
    ) -> anyhow::Result<()> {
        let url = format!(
            "{}/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/request-recovery",
            self.base_url
        );
        let response = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({}))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform checkpoint recovery request returned HTTP {status}");
        }
        Ok(())
    }

    /// `agent-work-continuity` task 2.6 (REQ-AWC-006). Deliberately not
    /// repository-scoped -- see `apps/server::external_operations`'s own
    /// doc for why (the same shape `/cluster/nodes` already uses).
    pub async fn list_due_external_operations(&self) -> anyhow::Result<Vec<DueExternalOperation>> {
        let url = format!("{}/external-operations/due", self.base_url);
        let response = self
            .http
            .get(url)
            .basic_auth("git", Some(&self.bearer_token))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform due-external-operations list returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    /// Reports one real result obtained from the external adapter's own
    /// `reconcile` call -- never fabricated here. The platform applies
    /// the pure state machine and decides what happens next (complete,
    /// retry, or a recorded failure); this call is a courier, not a
    /// decision-maker.
    pub async fn report_reconcile_result(
        &self,
        repo_id: &str,
        operation_id: &str,
        result: &agent_controller_core::ReconcileResult,
    ) -> anyhow::Result<ReconcileOutcome> {
        let url = format!(
            "{}/repos/{repo_id}/external-operations/{operation_id}/reconcile-result",
            self.base_url
        );
        let body = match result {
            agent_controller_core::ReconcileResult::Confirmed { external_job_id, provenance } => {
                serde_json::json!({"result": "confirmed", "external_job_id": external_job_id, "provenance": provenance})
            }
            agent_controller_core::ReconcileResult::NotFound => serde_json::json!({"result": "not_found"}),
            agent_controller_core::ReconcileResult::Unavailable(reason) => serde_json::json!({"result": "unavailable", "reason": reason}),
            agent_controller_core::ReconcileResult::Unknown(reason) => serde_json::json!({"result": "unknown", "reason": reason}),
        };
        let response = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform reconcile-result report returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    /// Read the run's immutable binding, never the current deployment's mode. No setting preserves the direct path.
    async fn configure_worker_gateway(
        &self,
        config: &mut ManagedWorkerConfig,
        repo_id: &str,
        run_id: &str,
        run_secret: &str,
    ) -> anyhow::Result<bool> {
        let gateway_url = config.gateway_url.clone();
        let gateway_url = gateway_url.as_deref().map(str::trim).filter(|url| !url.is_empty());
        if gateway_url.is_none() && !config.review_fix_expected {
            return Ok(false);
        }
        let run = self.agent_run_status(repo_id, run_id).await?;
        if config.review_fix_expected && run.review_fix.is_none() {
            anyhow::bail!("managed review fix has no bound checkout");
        }
        if let Some(fix) = run.review_fix {
            config.base_ref.clone_from(&fix.source_branch);
            config.review_fix = Some(fix);
        }
        let Some(gateway_url) = gateway_url else { return Ok(false) };
        if !matches!(run.gateway_mode.as_deref(), Some("shadow" | "enforce")) { return Ok(false) }
        let deployment_id = run.deployment_catalog_entity_id.as_deref()
            .filter(|id| !id.is_empty()).ok_or_else(|| anyhow::anyhow!("gateway run has no pinned deployment identity"))?;
        let url = reqwest::Url::parse(gateway_url).map_err(|error| anyhow::anyhow!("invalid APP_MODEL_GATEWAY_URL: {error}"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            anyhow::bail!("APP_MODEL_GATEWAY_URL must be an HTTP URL");
        }
        let base = gateway_url.trim_end_matches('/');
        config.model_url = format!("{base}/v1/deployments/{deployment_id}");
        config.gateway_mode = run.gateway_mode.clone();
        // The same run-scoped PAT as AGENT_WORKER_PLATFORM_TOKEN, not the provider key retained for rollback.
        config.model_secret_name = run_secret.to_owned();
        config.model_secret_key = "token".into();
        if let Some(advisor) = &mut config.advisor {
            advisor.model_url = format!("{base}/v1/deployments/{}", advisor.deployment_catalog_entity_id);
            advisor.secret_name = run_secret.to_owned();
            advisor.secret_key = "token".into();
        }
        Ok(true)
    }

    async fn agent_run_status(
        &self,
        repo_id: &str,
        run_id: &str,
    ) -> anyhow::Result<AgentRunStatusResponse> {
        let url = format!("{}/repos/{repo_id}/agent-runs/{run_id}", self.base_url);
        let response = self
            .http
            .get(url)
            .basic_auth("git", Some(&self.bearer_token))
            .send()
            .await?;
        if !response.status().is_success() {
            anyhow::bail!(
                "platform Agent Run read returned HTTP {}",
                response.status()
            );
        }
        Ok(response.json().await?)
    }

    async fn transition_agent_run(
        &self,
        repo_id: &str,
        run_id: &str,
        status: &str,
        summary: &str,
        outcome: &str,
    ) -> anyhow::Result<()> {
        let url = format!(
            "{}/repos/{repo_id}/agent-runs/{run_id}/transition",
            self.base_url
        );
        let response = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({"status": status, "summary": summary, "outcome": outcome}))
            .send()
            .await?;
        if !response.status().is_success() {
            anyhow::bail!(
                "platform Agent Run transition returned HTTP {}",
                response.status()
            );
        }
        Ok(())
    }

    /// Uses the existing platform Agent Run endpoint. The platform, not the
    /// controller, remains responsible for policy evaluation and grant issue.
    // Existing transaction composition keeps scope, version and actor parameters explicit.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_agent_run(
        &self,
        repo_id: &str,
        task_id: &str,
        repository_change_id: Option<&str>,
        run_id: Option<&str>,
        parent_run_id: Option<&str>,
        profile_id: &str,
        profile_version: u32,
        deployment: &agent_controller_core::ModelDeployment,
    ) -> anyhow::Result<CreatedAgentRun> {
        let url = format!("{}/repos/{repo_id}/agent-runs", self.base_url);
        let mut request = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token));
        if let Ok(credential) = std::env::var("APP_MANAGED_AGENT_CONTROLLER_CREDENTIAL")
            && !credential.is_empty()
        {
            request = request.header("x-managed-agent-controller-credential", credential);
        }
        let response = request
            .json(&serde_json::json!({
                "harness": "managed",
                "id": run_id,
                "agent_task_id": task_id,
                "parent_run_id": parent_run_id,
                // A continuation is only valid when its originating run is
                // attached to the same repository-change trace as its task.
                // Persist it at creation time; the checkpoint resume API
                // deliberately refuses to infer this relationship later.
                "repository_change_id": repository_change_id,
                "provider": deployment.provider,
                "model_id": deployment.model_id,
                "profile_id": profile_id,
                "profile_version": profile_version,
                "deployment_id": deployment.id,
                "deployment_version": deployment.version,
                "model_secret_store": deployment.credential_ref.store,
                "model_secret_name": deployment.credential_ref.name,
                "model_secret_version": deployment.credential_ref.version,
            }))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                let body = response.json::<serde_json::Value>().await.ok();
                if body.as_ref().and_then(|value| value.get("code")).and_then(serde_json::Value::as_str) == Some("token_budget") {
                    return Err(anyhow::Error::new(BudgetUnavailable {
                        retry_at: body.as_ref().and_then(|value| value.get("retry_at")).and_then(serde_json::Value::as_str).map(str::to_owned),
                    }));
                }
            }
            anyhow::bail!("platform Agent Run creation returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    /// Compensates a run created before a task-claim race is resolved. The
    /// platform remains the owner of the lifecycle transition and audit trail.
    pub async fn cancel_agent_run(&self, repo_id: &str, run_id: &str) -> anyhow::Result<()> {
        let url = format!(
            "{}/repos/{repo_id}/agent-runs/{run_id}/transition",
            self.base_url
        );
        let response = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({
                "status": "cancelled",
                "summary": "Managed claim lost a concurrent task race",
                "outcome": "claim_conflict",
            }))
            .send()
            .await?;
        if !response.status().is_success() {
            anyhow::bail!(
                "platform Agent Run cancellation returned HTTP {}",
                response.status()
            );
        }
        Ok(())
    }

    /// Establishes the platform-owned run before claiming the shared task.
    /// Losing the claim race is compensated by cancelling the just-created
    /// run, so external and managed workers do not leave an orphan lifecycle.
    pub async fn prepare_managed_run(
        &self,
        repo_id: &str,
        task_id: &str,
        profile_id: &str,
        profile_version: u32,
        deployment: &agent_controller_core::ModelDeployment,
    ) -> anyhow::Result<(CreatedAgentRun, ClaimedTask)> {
        // Read the immutable task trace before creating the run.  The claim
        // remains the atomic ownership decision below, while this makes the
        // run traceable from its first persisted record and therefore cold
        // recoverable after a waiting checkpoint.
        let task = self.task_details(repo_id, task_id).await?;
        if task.skill_tags.iter().any(|tag| tag == "pslc-prepare")
            && std::env::var("APP_MODEL_GATEWAY_URL").ok().is_none_or(|url| url.trim().is_empty())
        {
            anyhow::bail!("PSLC preparation requires APP_MODEL_GATEWAY_URL");
        }
        // Somebody else holds it (an agent claimed it through MCP): no run is created
        // for a dispatch that cannot succeed.
        if task.status != "open" {
            let current_subject = self.current_subject().await?;
            if task.claimed_by.as_deref() == Some(current_subject.as_str()) {
                anyhow::bail!("task is already claimed by this controller; leave its managed intent retryable for recovery");
            }
            return Err(anyhow::Error::new(ClaimConflict));
        }
        if task.execution_release == "held" || task.change_execution_release == "held" {
            return Err(anyhow::Error::new(StartFailure(StartDiagnosticCode::ReleaseHeld)));
        }
        let repository_change_id = task.repository_change_id.as_deref().ok_or_else(|| {
            anyhow::anyhow!("managed task has no repository change trace")
        })?;
        let run = self
            .create_agent_run(
                repo_id,
                task_id,
                Some(repository_change_id),
                None,
                None,
                profile_id,
                profile_version,
                deployment,
            )
            .await?;
        match self.claim_task(repo_id, task_id).await {
            Ok(task) => Ok((run, task)),
            Err(claim_error) => {
                if let Err(cancel_error) = self.cancel_agent_run(repo_id, &run.id).await {
                    tracing::error!(run_id = %run.id, %cancel_error, "failed to compensate Agent Run after claim race");
                }
                Err(claim_error.context(CreatedRunFailure(run.id)))
            }
        }
    }

    /// Creates the preallocated child run for a durable retry without releasing or reclaiming the task.
    pub async fn prepare_managed_retry_run(
        &self,
        retry: &ManagedJobRetry,
        profile: &agent_controller_core::AgentProfile,
        deployment: &agent_controller_core::ModelDeployment,
    ) -> anyhow::Result<(CreatedAgentRun, ClaimedTask)> {
        let task = self.task_details(&retry.repo_id, &retry.task_id).await?;
        if task.skill_tags.iter().any(|tag| tag == "pslc-prepare") {
            anyhow::bail!("PSLC retries require a new workflow attempt");
        }
        if task.status != "in_progress" || task.claimed_by.is_none() {
            anyhow::bail!("managed retry requires the original task claim to remain in progress");
        }
        if task.execution_release == "held" || task.change_execution_release == "held" {
            return Err(anyhow::Error::new(StartFailure(StartDiagnosticCode::ReleaseHeld)));
        }
        let repository_change_id = task.repository_change_id.as_deref().ok_or_else(|| {
            anyhow::anyhow!("managed retry task has no repository change trace")
        })?;
        let run = self.create_agent_run(
            &retry.repo_id,
            &retry.task_id,
            Some(repository_change_id),
            Some(&retry.child_run_id),
            Some(&retry.parent_run_id),
            &profile.id,
            profile.version,
            deployment,
        ).await?;
        Ok((run, task))
    }
}

impl RuntimeConfig {
    /// Loads the controller's deployment-facing environment variables.
    pub fn from_env() -> Result<Self, ConfigError> {
        let enabled =
            std::env::var("APP_AGENT_CONTROLLER_ENABLED").unwrap_or_else(|_| "false".into());
        let mode = std::env::var("APP_AGENT_CONTROLLER_MODE").unwrap_or_else(|_| "external".into());
        let controller =
            ControllerConfig::from_env_values(&enabled, &mode).map_err(ConfigError::Controller)?;
        let seconds = std::env::var("APP_AGENT_CONTROLLER_RECONCILE_INTERVAL_SECS")
            .unwrap_or_else(|_| "30".into())
            .parse::<u64>()
            .map_err(|_| ConfigError::InvalidInterval)?;
        if seconds == 0 {
            return Err(ConfigError::InvalidInterval);
        }
        let profile_catalog = std::env::var("APP_AGENT_CONTROLLER_PROFILE_CATALOG")
            .ok()
            .map(|payload| agent_controller_core::DispatchCatalog::from_json(payload.as_bytes()))
            .transpose()
            .map_err(|_| ConfigError::InvalidProfileCatalog)?;
        if controller.enabled
            && matches!(
                controller.mode,
                agent_controller_core::DispatchMode::Managed
                    | agent_controller_core::DispatchMode::Mixed
            )
            && profile_catalog.is_none()
            // The platform's own catalog can stand in for a bootstrap one.
            && PlatformTaskClient::from_env().is_none()
        {
            return Err(ConfigError::MissingProfileCatalog);
        }
        Ok(Self {
            controller,
            reconcile_interval: Duration::from_secs(seconds),
            profile_catalog,
        })
    }
}

/// A bounded process loop. Transport consumption and reconciliation are
/// intentionally injected later, so this process cannot accidentally create
/// a second task queue or a tight file-scanning loop.
pub async fn run_until_shutdown(config: RuntimeConfig) -> Result<(), std::io::Error> {
    if !config.controller.enabled {
        tracing::info!("agent controller disabled; exiting without starting workers");
        return Ok(());
    }

    let decision = config.controller.decision();
    tracing::info!(mode = ?config.controller.mode, ?decision, "agent controller started");
    let mut ticker = tokio::time::interval(config.reconcile_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                tracing::debug!(?decision, "bounded controller reconciliation tick");
            }
            result = tokio::signal::ctrl_c() => {
                result?;
                tracing::info!("agent controller shutdown requested");
                return Ok(());
            }
        }
    }
}

fn persisted_profile_selection(
    catalog: &agent_controller_core::DispatchCatalog,
    intent: &ManagedJobIntent,
    expected_deployment: Option<&(String, u32)>,
) -> anyhow::Result<agent_controller_core::DispatchSelection> {
    let profile = catalog
        .profiles
        .iter()
        .find(|profile| profile.id == intent.profile_id && profile.version == intent.profile_version)
        .cloned()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "durable intent references unavailable profile {}@{}",
                intent.profile_id,
                intent.profile_version
            )
        })?;
    if !profile.ready {
        anyhow::bail!(
            "durable intent references profile {}@{} that is no longer ready",
            intent.profile_id,
            intent.profile_version
        );
    }
    let runtime = catalog
        .runtimes
        .iter()
        .find(|runtime| {
            runtime.profile_id == intent.profile_id
                && runtime.profile_version == intent.profile_version
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "durable intent references unavailable runtime {}@{}",
                intent.profile_id,
                intent.profile_version
            )
        })?;
    // REQ-ECI-004: a started chain continues the deployment it was created
    // with. A runtime assignment that now points elsewhere is a mismatch, not
    // a new choice; the old code silently re-resolved it here.
    if let Some((expected_id, expected_version)) = expected_deployment
        && (runtime.deployment_id != *expected_id || runtime.deployment_version != *expected_version)
    {
        anyhow::bail!(
            "durable intent is pinned to deployment {}@{}, but runtime {}@{} now resolves {}@{}",
            expected_id,
            expected_version,
            intent.profile_id,
            intent.profile_version,
            runtime.deployment_id,
            runtime.deployment_version
        );
    }
    let deployment = catalog
        .deployments
        .iter()
        .find(|deployment| {
            deployment.id == runtime.deployment_id
                && deployment.version == runtime.deployment_version
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "runtime {}@{} references unavailable deployment {}@{}",
                intent.profile_id,
                intent.profile_version,
                runtime.deployment_id,
                runtime.deployment_version
            )
        })?;
    deployment
        .credential_ref
        .validate()
        .map_err(|error| anyhow::anyhow!("invalid model credential reference: {error}"))?;
    if !deployment.ready {
        anyhow::bail!(
            "durable intent references deployment {}@{} that is no longer ready",
            deployment.id,
            deployment.version
        );
    }
    let runtime = runtime.clone();
    Ok(agent_controller_core::DispatchSelection {
        profile,
        runtime,
        deployment: deployment.clone(),
        excluded: Vec::new(),
        unmatched_optional_capabilities: Vec::new(),
    })
}

/// REQ-ECI-004: the deployment an intent's own selection recorded, when its
/// `selection_explanation` still carries it. A pre-S3 intent may lack it; the
/// caller then falls back to the Run's durable fields or blocks.
fn deployment_from_explanation(explanation: Option<&serde_json::Value>) -> Option<(String, u32)> {
    let selected = explanation?.get("selected")?;
    let id = selected.get("deployment_id")?.as_str()?.to_owned();
    let version = u32::try_from(selected.get("deployment_version")?.as_u64()?).ok()?;
    Some((id, version))
}

/// Reconciles the dangerous case where the platform still records a live
/// managed attempt, but Kubernetes no longer has the Job identified by its
/// immutable operation key.  Recreating that Job would hand an old grant back
/// to an attempt whose environment was lost; request a fenced continuation
/// from the latest published checkpoint instead.
async fn recover_lost_managed_job(
    client: &PlatformTaskClient,
    adapter: &impl AgentExecutionAdapter,
    intent: &ManagedJobIntent,
    metrics: &ControllerMetrics,
) -> anyhow::Result<bool> {
    if intent.state != "job_created" {
        return Ok(false);
    }
    let Some(run_id) = intent.run_id.as_deref() else {
        anyhow::bail!("managed Job intent marked job_created without an Agent Run");
    };
    if let Some(operation) = adapter.lookup(&intent.operation_key).await?
        && adapter.observe(&operation).await?.is_some()
    {
        return Ok(false);
    }
    let run_status = client.agent_run_status(&intent.repo_id, run_id).await?.status;
    if !matches!(run_status.as_str(), "created" | "running") {
        return Ok(false);
    }

    let checkpoint_id = client
        .latest_published_checkpoint(&intent.repo_id, run_id)
        .await?;
    let outcome = match checkpoint_id.as_deref() {
        Some(checkpoint_id) => {
            client
                .request_checkpoint_recovery(&intent.repo_id, run_id, checkpoint_id)
                .await?;
            // The recovery request is durable before the old run is marked
            // lost.  Once the request has been accepted, retaining `running`
            // would misrepresent an environment that Kubernetes no longer
            // has.  The continuation fences this run before it can write.
            client
                .transition_agent_run(
                    &intent.repo_id,
                    run_id,
                    "failed",
                    "managed Kubernetes Job disappeared after a published checkpoint",
                    "lost",
                )
                .await?;
            format!(
                "managed Job disappeared; requested fenced recovery from checkpoint {checkpoint_id}"
            )
        }
        None => {
            client
                .transition_agent_run(
                    &intent.repo_id,
                    run_id,
                    "failed",
                    "managed Kubernetes Job disappeared before a recoverable checkpoint",
                    "lost_without_checkpoint",
                )
                .await?;
            "managed Job disappeared before any published checkpoint".to_owned()
        }
    };
    client
        .update_managed_intent(
            &intent.repo_id,
            &intent.id,
            "blocked",
            Some(run_id),
            Some(&outcome),
        )
        .await?;
    metrics.set_state(ControllerState::Waiting);
    metrics.blocked();
    tracing::warn!(
        intent_id = %intent.id,
        run_id,
        operation_key = %intent.operation_key,
        checkpoint_id = ?checkpoint_id,
        "managed Kubernetes Job disappeared; old attempt is not recreated"
    );
    Ok(true)
}

/// A run's grant token exists only in the response that created the run. A controller restarted
/// between creating the run and creating its Job has neither the token nor its Secret, so that Job
/// can never start.
#[derive(Debug)]
struct GrantLostAfterRestart;

impl std::fmt::Display for GrantLostAfterRestart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "managed Agent Run grant Secret is missing after controller restart")
    }
}

impl std::error::Error for GrantLostAfterRestart {}

/// Submit only after the durable operation key has been reconciled with the
/// execution backend. If lookup/observation is unavailable, the caller keeps
/// the platform intent due and never blindly repeats an uncertain submit.
async fn submit_managed_once<A, F, Fut>(
    adapter: &A,
    idempotency_key: &str,
    submit: F,
) -> anyhow::Result<()>
where
    A: AgentExecutionAdapter,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    if let Some(operation) = adapter.lookup(idempotency_key).await.map_err(|error| error.context(StartFailure(StartDiagnosticCode::JobLookupFailed)))?
        && adapter.observe(&operation).await.map_err(|error| error.context(StartFailure(StartDiagnosticCode::JobLookupFailed)))?.is_some()
    {
        return Ok(());
    }
    submit().await
}

/// An intent whose run exists but whose Job does not stays due only while that run can still start.
/// A run that already ended, or whose grant was lost with a controller restart, ends the intent
/// visibly instead of holding the profile's capacity on every sweep (live stand 2026-09-30).
/// Returns whether the intent was ended.
async fn end_intent_whose_run_cannot_start(
    client: &PlatformTaskClient,
    intent: &ManagedJobIntent,
    run_id: &str,
    create_error: Option<&anyhow::Error>,
) -> anyhow::Result<bool> {
    if create_error.is_some_and(|error| error.downcast_ref::<GrantLostAfterRestart>().is_some()) {
        client
            .transition_agent_run(
                &intent.repo_id,
                run_id,
                "cancelled",
                "the controller restarted after creating this run and before its Job; the run's grant token cannot be recovered",
                "grant_lost",
            )
            .await?;
        client
            .update_managed_intent(
                &intent.repo_id,
                &intent.id,
                "blocked",
                Some(run_id),
                Some("the Agent Run's grant was lost with a controller restart before its Job was created; the run is cancelled"),
            )
            .await?;
        return Ok(true);
    }
    let run = client.agent_run_status(&intent.repo_id, run_id).await?;
    if is_terminal_agent_run(&run.status) {
        let reason = format!("Agent Run {run_id} ended ({}) before its Job was created", run.status);
        client.update_managed_intent(&intent.repo_id, &intent.id, "blocked", Some(run_id), Some(&reason)).await?;
        return Ok(true);
    }
    Ok(false)
}

/// The state an intent takes when the profile, Runtime or deployment it was reserved for is not in the catalog now.
/// An intent that never began (no run) is not lost with it: a profile is edited, a Runtime switched off for a while, and the
/// tasks that wait for tonight must still be there in the morning, so it stays `pending` with the reason visible and is taken
/// when the catalog has the profile again. An intent that has a run was begun under that profile and is ended (`blocked`):
/// what it ran with cannot be re-selected under another. Returns the state it set.
fn state_without_profile(intent: &ManagedJobIntent) -> &'static str {
    if intent.run_id.is_none() && intent.state == "pending" { "pending" } else { "blocked" }
}

async fn settle_intent_without_profile(client: &PlatformTaskClient, intent: &ManagedJobIntent, error: &anyhow::Error) -> &'static str {
    let state = state_without_profile(intent);
    let _ = client
        .update_managed_intent(&intent.repo_id, &intent.id, state, intent.run_id.as_deref(), Some(&error.to_string()))
        .await;
    state
}

/// A sweep blocked before per-operation reconciliation still explains the already durable attempts.
async fn diagnose_due_startup(client: &PlatformTaskClient, code: StartDiagnosticCode) {
    match client.list_due_managed_intents().await {
        Ok(intents) => for intent in intents { DiagnosticTarget::intent(&intent).report(client, code).await; },
        Err(error) => tracing::warn!(%error, "startup diagnostics could not enumerate managed intents"),
    }
    match client.list_due_managed_retries().await {
        Ok(retries) => for retry in retries { DiagnosticTarget::retry(&retry).report(client, code).await; },
        Err(error) => tracing::warn!(%error, "startup diagnostics could not enumerate managed retries"),
    }
}

async fn reconcile_managed_intents(
    client: &PlatformTaskClient,
    adapter: &impl AgentExecutionAdapter,
    kubernetes: &KubernetesJobClient,
    catalog: &agent_controller_core::DispatchCatalog,
    worker_platform_base_url: &str,
    metrics: &ControllerMetrics,
) -> anyhow::Result<()> {
    let intents = client.list_due_managed_intents().await?;
    let repositories: std::collections::HashSet<String> = intents.iter().map(|intent| intent.repo_id.clone()).collect();
    for intent in intents {
        let target = DiagnosticTarget::intent(&intent);
        // REQ-ECI-004 / ECI-R4: a chain that already has a Run continues the
        // deployment recorded there (or in its own selection explanation). A
        // pre-S3 intent without that record is blocked, never re-resolved.
        let expected = match deployment_from_explanation(intent.selection_explanation.as_ref()) {
            Some(deployment) => Ok(Some(deployment)),
            None => match intent.run_id.as_deref() {
                None => Ok(None),
                Some(run_id) => client.agent_run_status(&intent.repo_id, run_id).await.map(|run| {
                    match (run.deployment_catalog_entity_id, run.deployment_version) {
                        (Some(id), Some(version)) => Some((id, version)),
                        _ => None,
                    }
                }),
            },
        };
        let expected = match expected {
            Ok(expected) => expected,
            Err(error) => {
                metrics.blocked();
                let state = settle_intent_without_profile(client, &intent, &error).await;
                target.report(client, StartDiagnosticCode::RetryProfileUnavailable).await;
                tracing::warn!(intent_id = %intent.id, %error, state, "managed intent reconciliation cannot read its recorded deployment");
                continue;
            }
        };
        if intent.run_id.is_some() && expected.is_none() {
            metrics.blocked();
            let error = anyhow::anyhow!("durable intent has no recorded deployment to continue; refusing to re-resolve it silently");
            let state = settle_intent_without_profile(client, &intent, &error).await;
            target.report(client, StartDiagnosticCode::RetryProfileUnavailable).await;
            tracing::warn!(intent_id = %intent.id, %error, state, "managed intent reconciliation is blocked by a missing deployment record");
            continue;
        }
        let selection = match persisted_profile_selection(catalog, &intent, expected.as_ref()) {
            Ok(selection) => selection,
            Err(error) => {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                let state = settle_intent_without_profile(client, &intent, &error).await;
                target.report(client, StartDiagnosticCode::RetryProfileUnavailable).await;
                tracing::warn!(
                    intent_id = %intent.id,
                    operation_key = %intent.operation_key,
                    %error,
                    state,
                    "managed intent reconciliation waits for or is blocked by its persisted profile"
                );
                continue;
            }
        };
        let spec = match agent_controller_core::build_job_spec(
            &intent.operation_key,
            &selection.profile_selection(),
        ) {
            Ok(spec) => spec,
            Err(error) => {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                let error_text = format!("{error:?}");
                let _ = client
                    .update_managed_intent(
                        &intent.repo_id,
                        &intent.id,
                        "blocked",
                        intent.run_id.as_deref(),
                        Some(&error_text),
                    )
                    .await;
                tracing::warn!(
                    intent_id = %intent.id,
                    operation_key = %intent.operation_key,
                    ?error,
                    "managed intent reconciliation is blocked by an invalid Job spec"
                );
                target.report(client, StartDiagnosticCode::JobSpecInvalid).await;
                continue;
            }
        };

        if intent.state == "job_created"
            && let Some(run_id) = intent.run_id.as_deref() {
                let run = target.checked(client, client.agent_run_status(&intent.repo_id, run_id).await, StartDiagnosticCode::CallbackFailed).await?;
                if is_terminal_agent_run(&run.status) {
                    if continues_after_run(&run) {
                        let retry_context = ManagedJobRetry {
                            id: String::new(), intent_id: intent.id.clone(), repo_id: intent.repo_id.clone(),
                            task_id: intent.task_id.clone(), attempt: intent.attempt,
                            parent_run_id: String::new(), child_run_id: run_id.to_owned(),
                            operation_key: intent.operation_key.clone(), profile_id: selection.profile.id.clone(),
                            profile_version: selection.profile.version, profile_attempt: 1, escalation_level: 0,
                            root_profile_id: selection.profile.id.clone(), root_profile_version: selection.profile.version,
                            state: intent.state.clone(), last_error: intent.last_error.clone(), active_time_remaining_seconds: None, process: None,
                        };
                        let escalation = target.checked(client, escalation_candidate(client, catalog, &retry_context).await, StartDiagnosticCode::RetryProfileUnavailable).await?;
                        let reservation = target.checked(client, client.reserve_managed_retry(
                            &intent.repo_id, &intent.id, run_id, selection.profile.max_attempts,
                            selection.profile.escalation_depth,
                            escalation.as_ref().map(|(id, version, attempts)| (id.as_str(), *version, *attempts)),
                            selection.profile.provider_retry_delay_seconds,
                            selection.profile.max_model_limit_wait_seconds,
                        ).await, StartDiagnosticCode::RetryPreparationFailed).await?;
                        tracing::info!(
                            intent_id = %intent.id,
                            parent_run_id = %run_id,
                            decision = %reservation.decision,
                            "terminal managed run retry decision reconciled"
                        );
                        if reservation.decision == "not_retryable" {
                            // The chain ends here (a legitimate no-op): leave the intent as any finished run does.
                            let note = format!("terminal run status={} outcome={:?} ends the chain", run.status, run.outcome);
                            client.update_managed_intent(&intent.repo_id, &intent.id, "blocked", Some(run_id), Some(&note)).await?;
                        }
                    } else {
                        let error = format!(
                            "terminal run status={} outcome={:?} is not retryable",
                            run.status, run.outcome
                        );
                        client.update_managed_intent(
                            &intent.repo_id,
                            &intent.id,
                            "blocked",
                            Some(run_id),
                            Some(&error),
                        ).await?;
                        tracing::warn!(intent_id = %intent.id, parent_run_id = %run_id, %error);
                    }
                    continue;
                }
            }

        match recover_lost_managed_job(client, adapter, &intent, metrics).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                tracing::warn!(
                    intent_id = %intent.id,
                    operation_key = %intent.operation_key,
                    %error,
                    "managed Job loss reconciliation is blocked"
                );
                target.report(client, StartDiagnosticCode::JobLookupFailed).await;
                continue;
            }
        }

        let (run_id, grant_token, task_id, repository_change_id, task_prompt, resolved_skillsets, review_instructions, review_fix_expected) =
            if let Some(run_id) = intent.run_id.clone() {
            match end_intent_whose_run_cannot_start(client, &intent, &run_id, None).await {
                Ok(true) => {
                    tracing::warn!(intent_id = %intent.id, %run_id, "managed intent ended: its Agent Run finished before its Job was created");
                    continue;
                }
                Ok(false) => {}
                Err(error) => {
                    metrics.set_state(ControllerState::Waiting);
                    metrics.blocked();
                    tracing::warn!(intent_id = %intent.id, %run_id, %error, "managed intent reconciliation could not read its Agent Run");
                    target.report(client, StartDiagnosticCode::CallbackFailed).await;
                    continue;
                }
            }
            let task = match client.task_details(&intent.repo_id, &intent.task_id).await {
                Ok(task) => task,
                Err(error) => {
                    metrics.set_state(ControllerState::Waiting);
                    metrics.blocked();
                    tracing::warn!(
                        intent_id = %intent.id,
                        task_id = %intent.task_id,
                        %error,
                        "managed intent reconciliation could not read its task description"
                    );
                    target.report(client, StartDiagnosticCode::TaskReadFailed).await;
                    continue;
                }
            };
            (
                run_id,
                None,
                task.id,
                task.repository_change_id,
                Some(task.description),
                task.resolved_skillsets,
                task.review_instructions,
                task.skill_tags.iter().any(|tag| tag == "ai-review-fix"),
            )
        } else {
            let (run, task) = match client
                .prepare_managed_run(
                    &intent.repo_id,
                    &intent.task_id,
                    &selection.profile.id,
                    selection.profile.version,
                    &selection.deployment,
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    if block_intent_on_claim_conflict(client, &intent.repo_id, &intent.id, &error).await {
                        target.report_error(client, &error, StartDiagnosticCode::ClaimConflict).await;
                        tracing::info!(intent_id = %intent.id, task_id = %intent.task_id, "the task was claimed by another executor; its dispatch intent is ended");
                        continue;
                    }
                    if let Some(budget) = error.downcast_ref::<BudgetUnavailable>() {
                        if let Err(update_error) = client.update_managed_intent_with_retry_at(
                            &intent.repo_id, &intent.id, "waiting_budget", None,
                            Some(&error.to_string()), budget.retry_at.as_deref(),
                        ).await {
                            tracing::warn!(intent_id = %intent.id, %update_error, "could not persist managed budget wait");
                        }
                    } else {
                        leave_intent_pending_after_dispatch_error(client, &intent.repo_id, &intent.id, &error).await;
                    }
                    metrics.set_state(ControllerState::Waiting);
                    metrics.blocked();
                    tracing::warn!(
                        intent_id = %intent.id,
                        operation_key = %intent.operation_key,
                        %error,
                        "managed intent reconciliation could not create its Agent Run"
                    );
                    target.report_error(client, &error, StartDiagnosticCode::RunPreparationFailed).await;
                    continue;
                }
            };
            if let Err(error) = client
                .update_managed_intent(
                    &intent.repo_id,
                    &intent.id,
                    "run_created",
                    Some(&run.id),
                    None,
                )
                .await
            {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                tracing::warn!(
                    intent_id = %intent.id,
                    run_id = %run.id,
                    %error,
                    "managed intent reconciliation could not persist Agent Run identity"
                );
                target.with_run(&run.id).report(client, StartDiagnosticCode::RunBindingFailed).await;
                continue;
            }
            (
                run.id,
                run.grant_token,
                task.id,
                task.repository_change_id,
                Some(task.description),
                task.resolved_skillsets,
                task.review_instructions,
                task.skill_tags.iter().any(|tag| tag == "ai-review-fix"),
            )
        };

        let target = target.with_run(&run_id);
        let Some(repository_change_id) = repository_change_id else {
            metrics.set_state(ControllerState::Waiting);
            metrics.blocked();
            let error = "managed task has no repository change trace";
            let _ = client
                .update_managed_intent(
                    &intent.repo_id,
                    &intent.id,
                    "blocked",
                    Some(&run_id),
                    Some(error),
                )
                .await;
            tracing::warn!(
                intent_id = %intent.id,
                task_id = %task_id,
                %error,
                "managed intent reconciliation is blocked without repository change trace"
            );
            target.report(client, StartDiagnosticCode::TraceMissing).await;
            continue;
        };

        let process = target.checked(client, process_for_run(
            catalog,
            &selection.profile,
            selection.runtime.role,
            intent.process.as_ref(),
        ), StartDiagnosticCode::ProcessUnavailable).await?;
        let advisor = advisor_for_run(catalog, &selection.profile, selection.runtime.role);
        match submit_managed_once(adapter, &spec.operation_key, || {
            adapter.submit(
                ManagedCreateRequest {
                    spec: &spec,
                    deployment: &selection.deployment,
                    repo_id: &intent.repo_id,
                    run_id: &run_id,
                    task_id: &task_id,
                    repository_change_id: &repository_change_id,
                    grant_token: grant_token.as_deref(),
                    task_prompt: task_prompt.as_deref(),
                    review_fix_expected,
                    resolved_skillsets: resolved_skillsets.as_ref(),
                    review_instructions: review_instructions.as_deref(),
                    worker_platform_base_url,
                    role: selection.runtime.role,
                    max_model_rounds: selection.profile.max_model_rounds,
                    max_tool_calls: selection.profile.max_tool_calls,
                    process,
                    advisor,
                    platform: client,
                },
            )
        })
        .await
        {
            Ok(()) => {
                target.checked(client, client
                    .update_managed_intent(
                        &intent.repo_id,
                        &intent.id,
                        "job_created",
                        Some(&run_id),
                        None,
                    )
                    .await, StartDiagnosticCode::JobBindingFailed).await?;
                metrics.claim();
                tracing::info!(
                    intent_id = %intent.id,
                    operation_key = %intent.operation_key,
                    run_id = %run_id,
                    "managed intent reconciled from the durable platform ledger"
                );
                target.report(client, StartDiagnosticCode::JobConfirmed).await;
            }
            Err(error) => {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                target.report(client, start_failure_code(&error, StartDiagnosticCode::JobSubmitUnknown)).await;
                if error.downcast_ref::<GrantLostAfterRestart>().is_some() {
                    match end_intent_whose_run_cannot_start(client, &intent, &run_id, Some(&error)).await {
                        Ok(_) => tracing::warn!(intent_id = %intent.id, %run_id, "managed intent ended: its Agent Run grant was lost with a controller restart; the run is cancelled"),
                        Err(end_error) => tracing::warn!(intent_id = %intent.id, %run_id, %end_error, "a managed intent with a lost grant could not be ended"),
                    }
                    continue;
                }
                let error_text = startup_failure_text(&error);
                let _ = client
                    .update_managed_intent(
                        &intent.repo_id,
                        &intent.id,
                        "run_created",
                        Some(&run_id),
                        Some(&error_text),
                    )
                    .await;
                tracing::warn!(
                    intent_id = %intent.id,
                    operation_key = %intent.operation_key,
                    run_id = %run_id,
                    error = %startup_failure_text(&error),
                    "managed intent remains due for another reconciliation sweep"
                );
            }
        }
    }
    reconcile_managed_task_recoveries(client, adapter, kubernetes).await?;
    reconcile_product_process_cancellations(client, adapter, kubernetes).await?;
    for repo_id in repositories {
        client.reconcile_product_process_pauses(&repo_id).await?;
    }
    Ok(())
}

async fn reconcile_managed_task_recoveries(
    client: &PlatformTaskClient,
    adapter: &impl AgentExecutionAdapter,
    kubernetes: &KubernetesJobClient,
) -> anyhow::Result<()> {
    for work in client.list_managed_task_recoveries().await? {
        let operation = match adapter.lookup(&work.operation_key).await {
            Ok(Some(operation)) => Some(operation),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(recovery_id = %work.id, operation_key = %work.operation_key, %error, "managed recovery operation lookup is uncertain");
                client.set_managed_task_recovery_status(&work, "unknown").await?;
                continue;
            }
        };
        let cancellation = match operation {
            Some(operation) => adapter.cancel(&operation).await?,
            None => AgentExecutionCancellation::Confirmed,
        };
        if cancellation != AgentExecutionCancellation::Confirmed {
            client.set_managed_task_recovery_status(&work, "stopping").await?;
            continue;
        }
        let run = client.agent_run_status(&work.repo_id, &work.run_id).await?;
        if !is_terminal_agent_run(&run.status) {
            client.transition_agent_run(
                &work.repo_id, &work.run_id, "cancelled",
                "Human recovery confirmed the managed operation stopped before requeue",
                "human_recovery",
            ).await?;
        }
        kubernetes.delete_managed_secret_for_run(&work.run_id).await?;
        client.confirm_managed_task_recovery(&work).await?;
        tracing::info!(recovery_id = %work.id, task_id = %work.task_id, status = %work.status, "managed task recovery confirmed after operation lookup");
    }
    Ok(())
}

async fn reconcile_product_process_cancellations(
    client: &PlatformTaskClient,
    adapter: &impl AgentExecutionAdapter,
    kubernetes: &KubernetesJobClient,
) -> anyhow::Result<()> {
    for work in client.list_product_process_cancellation_work().await? {
        let cancellation = cancel_product_process_operation(adapter, work.operation_key.as_deref()).await?;
        if cancellation != AgentExecutionCancellation::Confirmed {
            continue;
        }
        if let Some(run_id) = work.run_id.as_deref() {
            let run = client.agent_run_status(&work.repo_id, run_id).await?;
            if !is_terminal_agent_run(&run.status) {
                client.transition_agent_run(
                    &work.repo_id,
                    run_id,
                    "cancelled",
                    "product-process cancellation confirmed after its managed Job stopped",
                    "cancelled",
                ).await?;
            }
            kubernetes.delete_managed_secret_for_run(run_id).await?;
        }
        let confirmed = client.confirm_product_process_cancellation(&work.repo_id, &work.execution_id).await?;
        tracing::info!(repo_id = %work.repo_id, execution_id = %work.execution_id, confirmed, "product-process cancellation reconciled");
    }
    Ok(())
}

async fn cancel_product_process_operation(
    adapter: &impl AgentExecutionAdapter,
    operation_key: Option<&str>,
) -> anyhow::Result<AgentExecutionCancellation> {
    let Some(operation_key) = operation_key else {
        return Ok(AgentExecutionCancellation::Confirmed);
    };
    match adapter.lookup(operation_key).await? {
        Some(operation) => adapter.cancel(&operation).await,
        None => Ok(AgentExecutionCancellation::Confirmed),
    }
}

async fn escalation_candidate(
    client: &PlatformTaskClient,
    catalog: &agent_controller_core::DispatchCatalog,
    retry: &ManagedJobRetry,
) -> anyhow::Result<Option<(String, u32, u32)>> {
    let root = catalog.profiles.iter().find(|profile| {
        profile.id == retry.root_profile_id && profile.version == retry.root_profile_version
    });
    let Some(root) = root else { return Ok(None) };
    // Offered with every reservation, not only once the current profile's attempts are spent: the
    // platform also ends a profile early on two refused plans in a row (REQ-ACI-017, task 4.6) and
    // alone decides whether the candidate is used.
    if root.escalation_depth == 0 || retry.escalation_level >= root.escalation_depth as i32 {
        return Ok(None);
    }
    let task = client.task_details(&retry.repo_id, &retry.task_id).await?;
    let organization_id = client.repository_org_id(&retry.repo_id).await?;
    let requirements = task_requirements_from_tags(catalog, organization_id.as_deref(), &task.skill_tags);
    let mut eligible_catalog = catalog_for_task(catalog, &task.skill_tags)?;
    eligible_catalog.runtimes.retain(|runtime| {
        (runtime.profile_id != retry.root_profile_id || runtime.profile_version != retry.root_profile_version)
            && (runtime.profile_id != retry.profile_id || runtime.profile_version != retry.profile_version)
    });
    // REQ-MAR-016: an escalation is a stronger profile -- "more strong model and a raised budget". The
    // model itself is the operator's configuration, not something the platform can measure; the budget
    // is the checkable half, checked here: the candidate's pinned model-round budget is strictly higher
    // than the exhausted profile's and its tool-call budget is not lower. Without this an escalation
    // could repeat the same too-small budget under a new name.
    if let Some(failed) = catalog.profiles.iter().find(|profile| profile.id == retry.profile_id && profile.version == retry.profile_version) {
        eligible_catalog.runtimes.retain(|runtime| {
            catalog.profiles.iter().any(|profile| {
                profile.id == runtime.profile_id
                    && profile.version == runtime.profile_version
                    && profile.max_model_rounds > failed.max_model_rounds
                    && profile.max_tool_calls >= failed.max_tool_calls
            })
        });
    }
    let selected = eligible_catalog.dispatch(&agent_controller_core::DispatchRequest {
        repo_id: retry.repo_id.clone(),
        organization_id,
        role: agent_controller_core::ProfileRole::Coding,
        requirements,
        in_flight: std::collections::BTreeMap::new(),
    }).ok();
    Ok(selected.map(|selection| (
        selection.profile.id,
        selection.profile.version,
        selection.profile.max_attempts,
    )))
}

/// The profile a retry's Job is built from. The Job's deadline is the profile's own: a retry is not given what is left of an earlier
/// attempt's time (run-time-limits REQ-RTL-003), because a deadline cut to a few minutes kills the retry in the middle of a paid call.
/// A remaining time an older reservation stored on the retry is ignored; the chain is bounded by the profile's `max_attempts`.
fn retry_job_profile(base: agent_controller_core::ProfileSelection, _retry: &ManagedJobRetry) -> agent_controller_core::ProfileSelection {
    base
}

/// The limits of a run the worker enforces, from the Job spec the profile built (run-time-limits REQ-RTL-001, REQ-RTL-002): a command that
/// shows no progress is stopped after the profile's `idle_seconds`, and a command that shows progress is not stopped by time at all before the
/// Job's own ceiling. A hard cap the controller's deployment names stays as set.
fn apply_run_limits(worker_config: &mut ManagedWorkerConfig, spec: &agent_controller_core::ManagedJobSpec) {
    worker_config.command_timeout_seconds = spec.idle_seconds.to_string();
    if worker_config.command_hard_cap_seconds.is_none() {
        worker_config.command_hard_cap_seconds = Some(spec.deadline_seconds.to_string());
    }
}

async fn reconcile_managed_retries(
    client: &PlatformTaskClient,
    adapter: &impl AgentExecutionAdapter,
    catalog: &agent_controller_core::DispatchCatalog,
    worker_platform_base_url: &str,
    metrics: &ControllerMetrics,
) -> anyhow::Result<()> {
    for retry in client.list_due_managed_retries().await? {
        let intent = ManagedJobIntent {
            id: retry.intent_id.clone(), repo_id: retry.repo_id.clone(),
            task_id: retry.task_id.clone(), dedup_key: retry.operation_key.clone(),
            operation_key: retry.operation_key.clone(), profile_id: retry.profile_id.clone(),
            profile_version: retry.profile_version, attempt: retry.attempt,
            run_id: Some(retry.child_run_id.clone()), state: retry.state.clone(),
            last_error: retry.last_error.clone(), selection_explanation: None, lease_owner: None,
            next_reconcile_at: None, retry_at: None, process: None,
        };
        // REQ-ECI-004: a retry on the same profile continues the parent Run's
        // deployment. A deliberate escalation to another profile is allowed to
        // resolve that profile's deployment once; it is not a silent change.
        let escalated = retry.escalation_level > 0 || retry.profile_id != retry.root_profile_id;
        let expected = if escalated {
            None
        } else {
            let run = match client.agent_run_status(&retry.repo_id, &retry.parent_run_id).await {
                Ok(run) => run,
                Err(error) => {
                    let message = format!("the parent run's deployment could not be read: {error}");
                    let _ = client.update_managed_retry(&retry.repo_id, &retry.id, "blocked", Some(&message)).await;
                    metrics.blocked();
                    tracing::warn!(retry_id = %retry.id, %error, "managed retry cannot read its parent deployment");
                    DiagnosticTarget::retry(&retry).report(client, StartDiagnosticCode::RetryProfileUnavailable).await;
                    continue;
                }
            };
            match (run.deployment_catalog_entity_id, run.deployment_version) {
                (Some(id), Some(version)) => Some((id, version)),
                _ => {
                    let message = "the parent run has no recorded deployment to continue; refusing to re-resolve it silently";
                    let _ = client.update_managed_retry(&retry.repo_id, &retry.id, "blocked", Some(message)).await;
                    metrics.blocked();
                    tracing::warn!(retry_id = %retry.id, "managed retry is blocked by a missing parent deployment record");
                    DiagnosticTarget::retry(&retry).report(client, StartDiagnosticCode::RetryProfileUnavailable).await;
                    continue;
                }
            }
        };
        let selection = match persisted_profile_selection(catalog, &intent, expected.as_ref()) {
            Ok(value) => value,
            Err(error) => {
                let message = error.to_string();
                let _ = client.update_managed_retry(&retry.repo_id, &retry.id, "blocked", Some(&message)).await;
                metrics.blocked();
                tracing::warn!(retry_id = %retry.id, %error, "managed retry profile is unavailable");
                DiagnosticTarget::retry(&retry).report(client, StartDiagnosticCode::RetryProfileUnavailable).await;
                continue;
            }
        };
        let retry_profile = retry_job_profile(selection.profile_selection(), &retry);
        let spec = match agent_controller_core::build_job_spec(&retry.operation_key, &retry_profile) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("{error:?}");
                let _ = client.update_managed_retry(&retry.repo_id, &retry.id, "blocked", Some(&message)).await;
                metrics.blocked();
                tracing::warn!(retry_id = %retry.id, ?error, "managed retry Job spec is invalid");
                DiagnosticTarget::retry(&retry).report(client, StartDiagnosticCode::JobSpecInvalid).await;
                continue;
            }
        };
        if retry.state == "job_created" {
            let run = DiagnosticTarget::retry(&retry).checked(client, client.agent_run_status(&retry.repo_id, &retry.child_run_id).await, StartDiagnosticCode::CallbackFailed).await?;
            if is_terminal_agent_run(&run.status) {
                if continues_after_run(&run) {
                    let escalation = DiagnosticTarget::retry(&retry).checked(client, escalation_candidate(client, catalog, &retry).await, StartDiagnosticCode::RetryProfileUnavailable).await?;
                    let root_profile = catalog.profiles.iter()
                        .find(|profile| profile.id == retry.root_profile_id && profile.version == retry.root_profile_version);
                    let root_depth = root_profile.map(|profile| profile.escalation_depth).unwrap_or(0);
                    let reservation = DiagnosticTarget::retry(&retry).checked(client, client.reserve_managed_retry(
                        &retry.repo_id, &retry.intent_id, &retry.child_run_id, selection.profile.max_attempts,
                        root_depth, escalation.as_ref().map(|(id, version, attempts)| (id.as_str(), *version, *attempts)),
                        selection.profile.provider_retry_delay_seconds,
                        selection.profile.max_model_limit_wait_seconds,
                    ).await, StartDiagnosticCode::RetryPreparationFailed).await?;
                    if reservation.decision == "retry_reserved" {
                        tracing::info!(intent_id = %retry.intent_id, parent_run_id = %retry.child_run_id, "bounded managed retry reserved");
                    } else {
                        tracing::warn!(intent_id = %retry.intent_id, parent_run_id = %retry.child_run_id, decision = %reservation.decision, "managed retry chain did not continue");
                        if reservation.decision == "not_retryable" {
                            let note = format!("terminal run status={} outcome={:?} ends the chain", run.status, run.outcome);
                            client.update_managed_retry(&retry.repo_id, &retry.id, "finished", Some(&note)).await?;
                        }
                    }
                } else {
                    let state = if run.status == "completed" { "finished" } else { "blocked" };
                    let reason = format!("terminal run status={} outcome={:?}", run.status, run.outcome);
                    client.update_managed_retry(&retry.repo_id, &retry.id, state, Some(&reason)).await?;
                }
                continue;
            }
        }

        let operation = DiagnosticTarget::retry(&retry).checked(client, adapter.lookup(&retry.operation_key).await, StartDiagnosticCode::JobLookupFailed).await?;
        if let Some(operation) = operation
            && DiagnosticTarget::retry(&retry).checked(client, adapter.observe(&operation).await, StartDiagnosticCode::JobLookupFailed).await?.is_some()
        {
            if retry.state != "job_created" {
                client.update_managed_retry(&retry.repo_id, &retry.id, "job_created", None).await?;
            }
            continue;
        }
        let (run, task) = match client.prepare_managed_retry_run(&retry, &selection.profile, &selection.deployment).await {
            Ok(value) => value,
            Err(error) => {
                let message = error.to_string();
                // From the state this replica saw: if another replica won the race for the run and has moved the
                // retry on, this report must not overwrite it.
                let _ = client.update_managed_retry_from(&retry.repo_id, &retry.id, "blocked", Some(&message), Some(&retry.state)).await;
                metrics.blocked();
                tracing::warn!(retry_id = %retry.id, run_id = %retry.child_run_id, %error, "managed retry run preparation failed");
                DiagnosticTarget::retry(&retry).report(client, start_failure_code(&error, StartDiagnosticCode::RetryPreparationFailed)).await;
                continue;
            }
        };
        if retry.state == "reserved" {
            client.update_managed_retry(&retry.repo_id, &retry.id, "run_created", None).await?;
        }
        let Some(repository_change_id) = task.repository_change_id.as_deref() else {
            DiagnosticTarget::retry(&retry).report(client, StartDiagnosticCode::TraceMissing).await;
            client.update_managed_retry(&retry.repo_id, &retry.id, "blocked", Some("missing repository change trace")).await?;
            metrics.blocked();
            continue;
        };
        let process = DiagnosticTarget::retry(&retry).checked(client, process_for_run(
            catalog,
            &selection.profile,
            selection.runtime.role,
            retry.process.as_ref(),
        ), StartDiagnosticCode::ProcessUnavailable).await?;
        let advisor = advisor_for_run(catalog, &selection.profile, selection.runtime.role);
        match submit_managed_once(adapter, &retry.operation_key, || {
            adapter.submit(ManagedCreateRequest {
                spec: &spec,
                deployment: &selection.deployment,
                repo_id: &retry.repo_id,
                run_id: &run.id,
                task_id: &retry.task_id,
                repository_change_id,
                grant_token: run.grant_token.as_deref(),
                task_prompt: Some(&task.description),
                review_fix_expected: task.skill_tags.iter().any(|tag| tag == "ai-review-fix"),
                resolved_skillsets: task.resolved_skillsets.as_ref(),
                review_instructions: task.review_instructions.as_deref(),
                worker_platform_base_url,
                role: selection.runtime.role,
                max_model_rounds: selection.profile.max_model_rounds,
                max_tool_calls: selection.profile.max_tool_calls,
                process,
                advisor,
                platform: client,
            })
        })
        .await
        {
            Ok(()) => {
                DiagnosticTarget::retry(&retry).checked(client, client.update_managed_retry(&retry.repo_id, &retry.id, "job_created", None).await, StartDiagnosticCode::JobBindingFailed).await?;
                DiagnosticTarget::retry(&retry).report(client, StartDiagnosticCode::JobConfirmed).await;
                metrics.claim();
                tracing::info!(retry_id = %retry.id, parent_run_id = %retry.parent_run_id, run_id = %run.id, attempt = retry.attempt, "managed retry Job created");
            }
            Err(error) => {
                let message = error.to_string();
                let _ = client.update_managed_retry(&retry.repo_id, &retry.id, "run_created", Some(&message)).await;
                metrics.blocked();
                tracing::warn!(retry_id = %retry.id, run_id = %run.id, %error, "managed retry remains due for reconciliation");
                DiagnosticTarget::retry(&retry).report(client, start_failure_code(&error, StartDiagnosticCode::JobSubmitUnknown)).await;
            }
        }
    }
    Ok(())
}

/// One open task the platform offers for dispatch because no intent exists for it.
#[derive(Clone, Debug, Deserialize)]
pub struct UndispatchedTask {
    pub task_id: String,
    pub repo_id: String,
    #[serde(default)]
    pub skill_tags: Vec<String>,
    #[serde(default)]
    pub coding_ready: bool,
}

/// REQ-STS-003: dispatches the open tasks the platform offers, by the same rule as the event that opened them (`plan_for`) and the
/// same path (`dispatch_managed_plan`). A task no profile takes stays without an intent, with its reason recorded by the
/// path, and the next sweep tries it again. One task that fails does not stop the others.
async fn dispatch_undispatched_tasks(
    client: &PlatformTaskClient,
    metrics: &ControllerMetrics,
    controller: &agent_controller_core::ControllerConfig,
) -> anyhow::Result<usize> {
    let mut dispatched = 0;
    for task in client.list_undispatched_tasks().await? {
        let event = agent_controller_core::TaskStatusEvent {
            task_id: task.task_id.clone(),
            repo_id: task.repo_id,
            old_status: "undispatched".into(),
            new_status: "open".into(),
            skill_tags: task.skill_tags,
            coding_ready: task.coding_ready,
        };
        let Some(plan) = controller.plan_for(event) else { continue };
        if plan.decision != agent_controller_core::DispatchDecision::ManagedWorker {
            continue;
        }
        metrics.plan();
        match dispatch_managed_plan(client, metrics, &plan).await {
            Ok(()) => dispatched += 1,
            Err(error) => tracing::warn!(task_id = %task.task_id, %error, "dispatch of an open task without an intent failed; the next sweep tries it again"),
        }
    }
    Ok(dispatched)
}

/// Runs one managed dispatch plan to a durable intent and, when the profile has a slot, to a Job: profile selection, `reserve`,
/// lease, run and claim, Job. Both the task-status event and the sweep of open tasks without an intent go through it, so
/// a task that waits is selected and reserved in the one way. Every early return leaves the task as the platform has it:
/// the durable intent, or none when no profile took the task (the sweep offers it again).
async fn dispatch_managed_plan(
    client: &PlatformTaskClient,
    metrics: &ControllerMetrics,
    plan: &agent_controller_core::DispatchPlan,
) -> anyhow::Result<()> {
        let target = DiagnosticTarget::plan(plan);
        // REQ-ECI-002: the catalog and the status describing it come from one
        // snapshot, so a poll that lands between them cannot pair one catalog
        // with another snapshot's source/ETag.
        let (catalog_now, catalog_status) = metrics.catalog.snapshot();
        let Some(catalog) = &catalog_now else {
            target.report(client, StartDiagnosticCode::CatalogUnavailable).await;
            tracing::warn!(task_id = %plan.task_id, "managed dispatch blocked: profile catalog is not configured");
            return Ok(());
        };
        let pin = match execution_pin(&plan.skill_tags) {
            Ok(pin) => pin,
            Err(error) => {
                metrics.blocked();
                tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: invalid execution pin");
                target.report(client, StartDiagnosticCode::BindingInvalid).await;
                return Ok(());
            }
        };
        if let Some(reason) = pinned_dispatch_block(&catalog_status, pin.as_ref()) {
            metrics.blocked();
            tracing::warn!(task_id = %plan.task_id, %reason, "managed dispatch blocked: pinned execution configuration is not confirmed");
            target.report(client, StartDiagnosticCode::CatalogUnavailable).await;
            return Ok(());
        }
        let role = dispatch_role(&plan.skill_tags);
        let eligible_catalog = match catalog_for_task(catalog, &plan.skill_tags) {
            Ok(eligible) => eligible,
            Err(error) => {
                metrics.blocked();
                tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: invalid process profile binding");
                target.report(client, StartDiagnosticCode::BindingInvalid).await;
                return Ok(());
            }
        };
        if let Some(violation) = pin_catalog_violation(&eligible_catalog, pin.as_ref()) {
            metrics.blocked();
            tracing::warn!(task_id = %plan.task_id, %violation, "managed dispatch blocked: pinned execution configuration is unavailable");
            target.report(client, StartDiagnosticCode::BindingInvalid).await;
            return Ok(());
        }
        // An organization-scoped assignment can only match when the
        // repository's organization is known; so can the stack dictionary
        // that tells a stack requirement from a hint.
        let organization_id = match client.repository_org_id(&plan.repo_id).await {
            Ok(org) => org,
            Err(error) => {
                tracing::warn!(task_id = %plan.task_id, repo_id = %plan.repo_id, %error, "could not resolve the repository's organization; organization-scoped profile rules cannot apply to this dispatch");
                target.report(client, StartDiagnosticCode::RepositoryLookupFailed).await;
                None
            }
        };
        let requirements = task_requirements_from_tags(catalog, organization_id.as_deref(), &plan.skill_tags);
        let selection = match eligible_catalog.dispatch(&agent_controller_core::DispatchRequest {
            repo_id: plan.repo_id.clone(),
            organization_id: organization_id.clone(),
            role,
            requirements: requirements.clone(),
            in_flight: std::collections::BTreeMap::new(),
        }) {
            Ok(selection) => selection,
            Err(error) => {
                let agent_controller_core::DispatchError::NoEligibleProfile { excluded } = &error;
                let explanation = waiting_explanation(&eligible_catalog, &agent_controller_core::DispatchRequest {
                    repo_id: plan.repo_id.clone(),
                    organization_id: organization_id.clone(),
                    role,
                    requirements: requirements.clone(),
                    in_flight: std::collections::BTreeMap::new(),
                }, excluded);
                if let Err(persist_error) = client.record_dispatch_evaluation(
                    &plan.repo_id,
                    &plan.task_id,
                    &plan.operation_key,
                    "waiting",
                    &explanation,
                ).await {
                    tracing::error!(task_id = %plan.task_id, %persist_error, "failed to persist the managed profile selection failure");
                }
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                tracing::warn!(task_id = %plan.task_id, ?error, "managed dispatch blocked: no eligible profile");
                target.report(client, StartDiagnosticCode::NoEligibleProfile).await;
                return Ok(());
            }
        };
        if let Err(violation) = selection_matches_pin(&selection, pin.as_ref()) {
            metrics.blocked();
            tracing::warn!(task_id = %plan.task_id, %violation, "managed dispatch blocked: selection does not match the pinned execution configuration");
            target.report(client, StartDiagnosticCode::BindingInvalid).await;
            return Ok(());
        }
        let max_concurrency = selection
            .runtime
            .max_concurrency
            .min(selection.deployment.max_concurrency);
        let capacity_wait = capacity_wait_for(role, &|name| std::env::var(name).ok());
        let explanation = dispatch_explanation(&selection, role);
        if let Err(error) = client.record_dispatch_evaluation(
            &plan.repo_id,
            &plan.task_id,
            &plan.operation_key,
            "selected",
            &explanation,
        ).await {
            metrics.set_state(ControllerState::Waiting);
            metrics.blocked();
            tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: selection explanation could not be persisted");
            target.report(client, StartDiagnosticCode::SelectionPersistenceFailed).await;
            return Ok(());
        }
        if capacity_wait > Duration::ZERO {
            tracing::debug!(task_id = %plan.task_id, wait_secs = capacity_wait.as_secs(), "an explore dispatch waits up to this long for a free slot");
        }
        let process_to_pin = match process_for_run(catalog, &selection.profile, role, None) {
            Ok(process) => process,
            Err(error) => {
                metrics.blocked();
                tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: the profile's process could not be resolved");
                target.report(client, StartDiagnosticCode::ProcessUnavailable).await;
                return Ok(());
            }
        };
        let intent = match wait_for_capacity(
            || client.reserve_managed_intent(
                plan,
                &selection.profile,
                max_concurrency,
                &explanation,
                process_to_pin.as_deref(),
                Some(selection.deployment.id.as_str()),
            ),
            Duration::from_secs(5),
            capacity_wait,
        )
        .await
        {
            Ok(intent) => intent,
            Err(error) => {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: durable intent could not be reserved");
                target.report(client, start_failure_code(&error, StartDiagnosticCode::ReservationFailed)).await;
                return Ok(());
            }
        };
        if intent.state == "blocked" || intent.state == "job_created" {
            metrics.redelivery();
            tracing::debug!(task_id = %plan.task_id, operation_key = %intent.operation_key, state = %intent.state, "managed intent already reconciled");
            return Ok(());
        }
        if intent.profile_id != selection.profile.id || intent.profile_version != selection.profile.version {
            metrics.set_state(ControllerState::Waiting);
            metrics.blocked();
            tracing::warn!(
                task_id = %plan.task_id,
                operation_key = %intent.operation_key,
                expected_profile = %selection.profile.id,
                expected_version = selection.profile.version,
                actual_profile = %intent.profile_id,
                actual_version = intent.profile_version,
                "managed dispatch blocked: durable intent profile changed"
            );
            DiagnosticTarget::intent(&intent).report(client, StartDiagnosticCode::ProfileMismatch).await;
            return Ok(());
        }
        let intent = match client.acquire_managed_intent_lease(intent.clone()).await {
            Ok(intent) => intent,
            Err(error) => {
                metrics.redelivery();
                tracing::debug!(task_id = %plan.task_id, %error, "managed intent is already being reconciled by another controller");
                DiagnosticTarget::intent(&intent).report(client, StartDiagnosticCode::LeaseUnavailable).await;
                return Ok(());
            }
        };
        let (
            run_id,
            grant_token,
            task_status,
            claimed_by,
            task_id,
            repository_change_id,
            task_prompt,
            resolved_skillsets,
            review_instructions,
        ) = if let Some(run_id) = intent.run_id.clone() {
            let task = match client.task_details(&plan.repo_id, &plan.task_id).await {
                Ok(task) => task,
                Err(error) => {
                    metrics.set_state(ControllerState::Waiting);
                    metrics.blocked();
                    tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: task description could not be read");
                    DiagnosticTarget::intent(&intent).report(client, StartDiagnosticCode::TaskReadFailed).await;
                    return Ok(());
                }
            };
            (
                run_id,
                None,
                task.status,
                task.claimed_by,
                task.id,
                task.repository_change_id,
                Some(task.description),
                task.resolved_skillsets,
                task.review_instructions,
            )
        } else {
            let (run, task) = match client
                .prepare_managed_run(
                    &plan.repo_id,
                    &plan.task_id,
                    &selection.profile.id,
                    selection.profile.version,
                    &selection.deployment,
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    if block_intent_on_claim_conflict(client, &plan.repo_id, &intent.id, &error).await {
                        DiagnosticTarget::intent(&intent).report_error(client, &error, StartDiagnosticCode::ClaimConflict).await;
                        tracing::info!(task_id = %plan.task_id, "the task was claimed by another executor; its dispatch intent is ended");
                        return Ok(());
                    }
                    leave_intent_pending_after_dispatch_error(client, &plan.repo_id, &intent.id, &error).await;
                    DiagnosticTarget::intent(&intent).report_error(client, &error, StartDiagnosticCode::RunPreparationFailed).await;
                    tracing::warn!(task_id = %plan.task_id, %error, "managed controller could not create and claim task");
                    return Ok(());
                }
            };
            if let Err(error) = client
                .update_managed_intent(
                    &plan.repo_id,
                    &intent.id,
                    "run_created",
                    Some(&run.id),
                    None,
                )
                .await
            {
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                tracing::warn!(task_id = %plan.task_id, run_id = %run.id, %error, "managed dispatch blocked: Agent Run identity was not durably recorded");
                DiagnosticTarget::intent(&intent).with_run(&run.id).report(client, StartDiagnosticCode::RunBindingFailed).await;
                return Ok(());
            }
            (
                run.id,
                run.grant_token,
                task.status,
                task.claimed_by,
                task.id,
                task.repository_change_id,
                Some(task.description),
                task.resolved_skillsets,
                task.review_instructions,
            )
        };
        let target = DiagnosticTarget::intent(&intent).with_run(&run_id);
        let Some(repository_change_id) = repository_change_id else {
            metrics.set_state(ControllerState::Waiting);
            metrics.blocked();
            let error = "managed task has no repository change trace";
            let _ = client
                .update_managed_intent(
                    &plan.repo_id,
                    &intent.id,
                    "blocked",
                    Some(&run_id),
                    Some(error),
                )
                .await;
            tracing::warn!(
                task_id = %task_id,
                run_id = %run_id,
                %error,
                "managed dispatch blocked without repository change trace"
            );
            target.report(client, StartDiagnosticCode::TraceMissing).await;
            return Ok(());
        };
        let namespace = std::env::var("APP_AGENT_CONTROLLER_NAMESPACE")
            .unwrap_or_else(|_| "default".into());
        let worker_platform_base_url = std::env::var(
            "APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL",
        )
        .or_else(|_| std::env::var("APP_PLATFORM_BASE_URL"));
        let job_result = match (
            agent_controller_core::build_job_spec(
                &intent.operation_key,
                &selection.profile_selection(),
            ),
            worker_platform_base_url,
            KubernetesJobClient::in_cluster(namespace).await,
        ) {
            (Ok(spec), Ok(worker_url), Ok(kubernetes)) => {
                let role = dispatch_role(&plan.skill_tags);
                let process = target.checked(client, process_for_run(
                    catalog,
                    &selection.profile,
                    role,
                    intent.process.as_ref(),
                ), StartDiagnosticCode::ProcessUnavailable).await?;
                let advisor =
                    advisor_for_run(catalog, &selection.profile, role);
                submit_managed_once(&kubernetes, &spec.operation_key, || {
                    kubernetes.submit(ManagedCreateRequest {
                        spec: &spec,
                        deployment: &selection.deployment,
                        repo_id: &plan.repo_id,
                        run_id: &run_id,
                        task_id: &task_id,
                        repository_change_id: &repository_change_id,
                        grant_token: grant_token.as_deref(),
                        task_prompt: task_prompt.as_deref(),
                        review_fix_expected: plan.skill_tags.iter().any(|tag| tag == "ai-review-fix"),
                        resolved_skillsets: resolved_skillsets.as_ref(),
                        review_instructions: review_instructions.as_deref(),
                        worker_platform_base_url: &worker_url,
                        role,
                        max_model_rounds: selection.profile.max_model_rounds,
                        max_tool_calls: selection.profile.max_tool_calls,
                        process,
                        advisor,
                        platform: client,
                    })
                })
                .await
            }
            (Err(error), _, _) => Err(anyhow::anyhow!(format!("{error:?}")).context(StartFailure(StartDiagnosticCode::JobSpecInvalid))),
            (_, Err(_), _) => Err(anyhow::anyhow!(
                "worker-visible platform base URL is not configured"
            ).context(StartFailure(StartDiagnosticCode::WorkerUrlMissing))),
            (_, _, Err(error)) => Err(error.context(StartFailure(StartDiagnosticCode::KubernetesUnavailable))),
        };
        match job_result {
            Ok(()) => {
                target.report(client, StartDiagnosticCode::JobConfirmed).await;
                target.checked(client, client
                    .update_managed_intent(
                        &plan.repo_id,
                        &intent.id,
                        "job_created",
                        Some(&run_id),
                        None,
                    )
                    .await, StartDiagnosticCode::JobBindingFailed).await?;
                metrics.claim();
                tracing::info!(
                    task_id = %plan.task_id,
                    run_id = %run_id,
                    operation_key = %intent.operation_key,
                    task_status = %task_status,
                    claimed_by = ?claimed_by,
                    "managed controller reconciled durable intent and Kubernetes Job"
                );
            }
            Err(error) => {
                target.report(client, start_failure_code(&error, StartDiagnosticCode::JobSubmitUnknown)).await;
                metrics.set_state(ControllerState::Waiting);
                metrics.blocked();
                let error_text = startup_failure_text(&error);
                let _ = client
                    .update_managed_intent(
                        &plan.repo_id,
                        &intent.id,
                        "run_created",
                        Some(&run_id),
                        Some(&error_text),
                    )
                    .await;
                tracing::warn!(
                    task_id = %plan.task_id,
                    run_id = %run_id,
                    operation_key = %intent.operation_key,
                    error = %startup_failure_text(&error),
                    "managed task remains durable and will be reconciled again"
                );
            }
        }
    Ok(())
}

/// Consumes the platform task-status topic. This process only plans work;
/// claiming and managed execution are separate adapters with their own
/// idempotency boundaries.
pub async fn run_event_loop(config: RuntimeConfig, brokers: &str) -> anyhow::Result<()> {
    if !config.controller.enabled {
        return Ok(());
    }
    let consumer: StreamConsumer = ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "agent-controller")
        .set("enable.auto.commit", "true")
        .create()?;
    consumer.subscribe(&["task-status-changed", "agent-checkpoint-recovery"])?;
    let mut messages = consumer.stream();
    let task_client = PlatformTaskClient::from_env();
    // `agent-work-continuity` task 2.6 built `reconcile_external_operations`
    // and the REST surface it drives, but never wired either into this
    // process's own loop -- found live while proving task 3.1 end to end:
    // an operation left `WaitingExternal` stayed there forever, because
    // nothing ever polled `/external-operations/due`. Same env-gated shape
    // as `task_client`/`profile_catalog` above: absent config means this
    // half of reconciliation is simply not run, not a startup failure.
    let external_adapter = std::env::var("APP_AGENT_CONTROLLER_EXTERNAL_ENDPOINT")
        .ok()
        .map(|endpoint| ExternalHttpAdapter::new(endpoint, ExternalHttpFault::None))
        .transpose()
        .unwrap_or_else(|error: anyhow::Error| {
            tracing::warn!(%error, "invalid APP_AGENT_CONTROLLER_EXTERNAL_ENDPOINT; external-operation reconciliation stays disabled");
            None
        });
    let metrics = Arc::new(ControllerMetrics::default());
    // The catalog dispatch reads: the bootstrap from the environment until the
    // platform has one, then the platform's, polled without a restart.
    metrics.catalog.seed_env(config.profile_catalog.clone());
    if let Some(client) = &task_client {
        let seconds = std::env::var("APP_AGENT_CONTROLLER_CATALOG_POLL_SECS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|s| *s > 0).unwrap_or(30);
        catalog_sync::spawn_poller(Arc::clone(&metrics.catalog), client.clone(), Duration::from_secs(seconds));
    }
    let observability = start_observability_server(Arc::clone(&metrics)).await?;
    metrics.set_state(ControllerState::Idle);
    let mut reconcile_tick = tokio::time::interval(config.reconcile_interval);
    reconcile_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    reconcile_tick.tick().await;
    tracing::info!(
        brokers,
        "agent controller subscribed to task-status-changed"
    );
    metrics.set_ready(true);
    loop {
        tokio::select! {
            _ = reconcile_tick.tick() => {
                metrics.set_state(ControllerState::Idle);
                if let Some(client) = &task_client {
                    let namespace = std::env::var("APP_AGENT_CONTROLLER_NAMESPACE").unwrap_or_else(|_| "default".into());
                    match KubernetesJobClient::in_cluster(namespace).await {
                        Ok(kubernetes) => {
                            if let Err(error) = kubernetes.recovery_jobs(client).await {
                                metrics.set_state(ControllerState::Waiting);
                                metrics.blocked();
                                tracing::warn!(%error, "recovery Job reconciliation is blocked");
                            }
                            if let Err(error) = kubernetes.managed_jobs(client).await {
                                metrics.set_state(ControllerState::Waiting);
                                metrics.blocked();
                                tracing::warn!(%error, "managed Job reconciliation is blocked");
                            }
                            let catalog_now = metrics.catalog.current();
                            if let Some(catalog) = &catalog_now {
                                let worker_platform_base_url = std::env::var(
                                    "APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL",
                                )
                                .or_else(|_| std::env::var("APP_PLATFORM_BASE_URL"));
                                match worker_platform_base_url {
                                    Ok(worker_platform_base_url) => {
                                        if let Err(error) = reconcile_managed_intents(
                                            client,
                                            &kubernetes,
                                            &kubernetes,
                                            catalog,
                                            &worker_platform_base_url,
                                            &metrics,
                                        )
                                        .await
                                        {
                                            metrics.set_state(ControllerState::Waiting);
                                            metrics.blocked();
                                            tracing::warn!(%error, "durable managed intent reconciliation sweep failed");
                                        }
                                        if let Err(error) = reconcile_managed_retries(
                                            client,
                                            &kubernetes,
                                            catalog,
                                            &worker_platform_base_url,
                                            &metrics,
                                        )
                                        .await
                                        {
                                            metrics.set_state(ControllerState::Waiting);
                                            metrics.blocked();
                                            tracing::warn!(%error, "durable managed retry reconciliation sweep failed");
                                        }
                                    }
                                    Err(_) => {
                                        metrics.set_state(ControllerState::Waiting);
                                        metrics.blocked();
                                        tracing::warn!("durable managed intent reconciliation is blocked: worker-visible platform base URL is not configured");
                                        diagnose_due_startup(client, StartDiagnosticCode::WorkerUrlMissing).await;
                                    }
                                }
                            } else {
                                diagnose_due_startup(client, StartDiagnosticCode::CatalogUnavailable).await;
                            }
                        }
                        Err(error) => {
                            metrics.set_state(ControllerState::Waiting);
                            metrics.blocked();
                            tracing::warn!(%error, "recovery Job reconciliation cannot connect to Kubernetes");
                            diagnose_due_startup(client, StartDiagnosticCode::KubernetesUnavailable).await;
                        }
                    }
                }
                if let Some(client) = &task_client
                    && let Err(error) = dispatch_undispatched_tasks(client, &metrics, &config.controller).await
                {
                    metrics.set_state(ControllerState::Waiting);
                    metrics.blocked();
                    tracing::warn!(%error, "sweep of open tasks without a dispatch intent failed");
                }
                if let (Some(client), Some(adapter)) = (&task_client, &external_adapter)
                    && let Err(error) = reconcile_external_operations(client, adapter).await
                {
                    metrics.set_state(ControllerState::Waiting);
                    metrics.blocked();
                    tracing::warn!(%error, "external-operation reconciliation sweep failed");
                }
                tracing::debug!(snapshot = ?metrics.snapshot(), "bounded controller reconciliation tick");
            }
            result = tokio::signal::ctrl_c() => {
                result?;
                metrics.set_ready(false);
                observability.abort();
                tracing::info!(?metrics, snapshot = ?metrics.snapshot(), "agent controller metrics at shutdown");
                return Ok(());
            }
            message = messages.next() => {
                let Some(message) = message else { return Ok(()) };
                let message = message?;
                metrics.set_state(ControllerState::Running);
                metrics.event();
                let Some(payload) = message.payload() else { continue };
                if message.topic() == "agent-checkpoint-recovery" {
                    let recovery = match agent_controller_core::CheckpointRecoveryEvent::from_json(payload) {
                        Ok(event) => event,
                        Err(error) => {
                            tracing::warn!(%error, "ignoring malformed checkpoint recovery payload");
                            continue;
                        }
                    };
                    let Some(client) = &task_client else {
                        metrics.set_state(ControllerState::Waiting);
                        metrics.blocked();
                        tracing::warn!(repo_id = %recovery.repo_id, run_id = %recovery.run_id, checkpoint_id = %recovery.checkpoint_id, "checkpoint recovery blocked: platform client is not configured");
                        continue;
                    };
                    match client.resume_checkpoint(&recovery.repo_id, &recovery.run_id, &recovery.checkpoint_id).await {
                        Ok(mut resumed) => {
                            // The REST response intentionally carries only
                            // platform recovery data; the event supplies the
                            // repository scope needed by later reconciliation.
                            resumed.repo_id = recovery.repo_id.clone();
                            let catalog_now = metrics.catalog.current();
                            let Some(catalog) = &catalog_now else {
                                metrics.set_state(ControllerState::Waiting);
                                metrics.blocked();
                                tracing::warn!(run_id = %resumed.run_id, "checkpoint recovery blocked: profile catalog is not configured");
                                continue;
                            };
                            let selection = match recovery_selection(catalog, &resumed) {
                                Ok(selection) => selection,
                                Err(reason) => {
                                    metrics.set_state(ControllerState::Waiting);
                                    metrics.blocked();
                                    tracing::warn!(run_id = %resumed.run_id, %reason, "checkpoint recovery blocked: no eligible worker profile");
                                    continue;
                                }
                            };
                            resumed.max_model_rounds = selection.profile.max_model_rounds;
                            resumed.max_tool_calls = selection.profile.max_tool_calls;
                            let operation_key = format!("recovery:{}:{}", recovery.repo_id, recovery.checkpoint_id);
                            let spec = match agent_controller_core::build_job_spec(&operation_key, &selection.profile_selection()) {
                                Ok(spec) => spec,
                                Err(error) => {
                                    metrics.set_state(ControllerState::Waiting);
                                    metrics.blocked();
                                    tracing::warn!(run_id = %resumed.run_id, ?error, "checkpoint recovery blocked: worker Job spec is invalid");
                                    continue;
                                }
                            };
                            let namespace = std::env::var("APP_AGENT_CONTROLLER_NAMESPACE").unwrap_or_else(|_| "default".into());
                            let worker_platform_base_url = std::env::var(
                                "APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL",
                            )
                            .or_else(|_| std::env::var("APP_PLATFORM_BASE_URL"));
                            let job_result = match (
                                KubernetesJobClient::in_cluster(namespace).await,
                                worker_platform_base_url,
                            ) {
                                (Ok(adapter), Ok(worker_platform_base_url)) => adapter
                                    .submit_recovery(
                                        &spec,
                                        &resumed,
                                        &selection.deployment,
                                        &worker_platform_base_url,
                                        client,
                                    )
                                    .await,
                                (_, Err(_)) => Err(anyhow::anyhow!(
                                    "worker-visible platform base URL is not configured"
                                )),
                                (Err(error), _) => Err(error),
                            };
                            match job_result {
                                Ok(()) => {
                                    if let Err(error) = client.transition_agent_run(
                                        &recovery.repo_id,
                                        &resumed.run_id,
                                        "running",
                                        "managed recovery Job created",
                                        "job_created",
                                    ).await {
                                        metrics.set_state(ControllerState::Waiting);
                                        metrics.blocked();
                                        tracing::warn!(%error, run_id = %resumed.run_id, "worker Job exists but Agent Run could not be marked running; reconciliation will retry");
                                    } else {
                                        tracing::info!(run_id = %resumed.run_id, parent_run_id = %resumed.parent_run_id, fencing_epoch = resumed.fencing_epoch, branch = %resumed.workspace.branch, "checkpoint recovery claimed, workspace restored and worker Job created");
                                    }
                                }
                                Err(error) => {
                                    metrics.set_state(ControllerState::Waiting);
                                    metrics.blocked();
                                    tracing::warn!(%error, run_id = %resumed.run_id, "checkpoint recovery restored but worker Job was not created");
                                }
                            }
                        }
                        Err(error) => {
                            metrics.set_state(ControllerState::Waiting);
                            metrics.blocked();
                            tracing::warn!(%error, repo_id = %recovery.repo_id, run_id = %recovery.run_id, checkpoint_id = %recovery.checkpoint_id, "checkpoint recovery was not claimed");
                        }
                    }
                    continue;
                }
                let event = match agent_controller_core::TaskStatusEvent::from_json(payload) {
                    Ok(event) => event,
                    Err(error) => {
                        tracing::warn!(%error, "ignoring malformed task-status-changed payload");
                        continue;
                    }
                };
                if let Some(plan) = config.controller.plan_for(event) {
                    metrics.plan();
                    tracing::info!(task_id = %plan.task_id, decision = ?plan.decision, skill_tags = ?plan.skill_tags, "task dispatch plan created");
                    if plan.decision == agent_controller_core::DispatchDecision::ManagedWorker
                        && let Some(client) = &task_client
                    {
                        dispatch_managed_plan(client, &metrics, &plan).await?;
                    }
            }
        }
    }
}

}

#[derive(Debug)]
pub enum ConfigError {
    Controller(agent_controller_core::ConfigError),
    InvalidInterval,
    InvalidProfileCatalog,
    MissingProfileCatalog,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Controller(error) => write!(f, "invalid controller configuration: {error:?}"),
            Self::InvalidInterval => write!(f, "reconcile interval must be a positive integer"),
            Self::InvalidProfileCatalog => write!(f, "profile catalog is invalid JSON"),
            Self::MissingProfileCatalog => {
                write!(f, "managed controller requires a profile catalog")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    include!("controller_gateway_tests.rs");
    /// REQ-ACI-022: the worker reports `verified_noop` as `completed`; the controller must still ask the
    /// server, or an attempt that did nothing would end the chain as a success.
    #[test]
    fn a_completed_verified_noop_goes_to_the_server_for_its_decision() {
        let run = |status: &str, outcome: Option<&str>| AgentRunStatusResponse { review_fix: None, status: status.into(), outcome: outcome.map(str::to_owned), agent_task_id: None, gateway_mode: None, deployment_catalog_entity_id: None, deployment_version: None };
        assert!(continues_after_run(&run("completed", Some("verified_noop"))));
        assert!(continues_after_run(&run("failed", Some("verified_noop"))));
        assert!(continues_after_run(&run("failed", Some("failed"))));
        assert!(!continues_after_run(&run("completed", Some("failed"))));
        assert!(!continues_after_run(&run("completed", None)));
        assert!(!continues_after_run(&run("failed", Some("needs_decomposition"))));
    }

    use super::*;

    /// A platform stand-in that answers by "METHOD path" and records what it was asked.
    async fn recording_platform(routes: Vec<(&'static str, &'static str, &'static str)>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let routes = routes.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let mut words = head.split_whitespace();
                    let request = format!("{} {}", words.next().unwrap_or(""), words.next().unwrap_or(""));
                    log.lock().unwrap().push(request.clone());
                    let (status, body) = routes.iter().find(|(key, _, _)| request == *key).map(|(_, status, body)| (*status, *body)).unwrap_or(("404 Not Found", "{}"));
                    let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        (base, seen)
    }

    const TASK_OPEN: &str = r#"{"id":"t","status":"open","claimed_by":null,"repository_change_id":"c","description":"d"}"#;
    const TASK_HELD: &str = r#"{"id":"t","status":"open","claimed_by":null,"repository_change_id":"c","description":"d","execution_release":"released","change_execution_release":"held"}"#;

    #[tokio::test]
    async fn missing_catalog_persists_a_pre_run_diagnostic() {
        let (base, seen) = recording_platform(vec![("POST /repos/r/tasks/t/start-diagnostics", "204 No Content", "")]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let plan = agent_controller_core::DispatchPlan {
            repo_id: "r".into(), task_id: "t".into(), operation_key: "managed:r:t".into(),
            decision: agent_controller_core::DispatchDecision::ManagedWorker, skill_tags: vec![],
        };
        dispatch_managed_plan(&client, &ControllerMetrics::default(), &plan).await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["POST /repos/r/tasks/t/start-diagnostics"], "a configuration failure must survive the controller log, without creating a run");
    }

    /// Real dispatcher boundaries, through the HTTP client used by production. Error bodies must never become diagnostic text.
    #[tokio::test]
    async fn start_diagnostics_cover_selection_reservation_and_budget_refusals() {
        use axum::{body::Bytes, http::{Method, Uri}};
        #[derive(Default)]
        struct Platform { mode: &'static str, facts: Mutex<Vec<serde_json::Value>>, calls: Mutex<Vec<String>> }
        async fn handle(State(state): State<Arc<Platform>>, method: Method, uri: Uri, body: Bytes) -> (StatusCode, axum::Json<serde_json::Value>) {
            let path = uri.path();
            state.calls.lock().unwrap().push(format!("{method} {path}"));
            let json = |status, value| (status, axum::Json(value));
            if path.ends_with("/start-diagnostics") {
                state.facts.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
                return json(StatusCode::NO_CONTENT, serde_json::Value::Null);
            }
            if path.ends_with("/dispatch-evaluation") { return json(StatusCode::NO_CONTENT, serde_json::Value::Null); }
            if path == "/repos/r" { return json(StatusCode::OK, serde_json::json!({"org_id": null, "clone_path": "org/repo"})); }
            if path == "/repos/r/tasks/t" { return json(StatusCode::OK, serde_json::from_str(TASK_OPEN).unwrap()); }
            if path == "/repos/r/agent-runs" {
                return if matches!(state.mode, "secret" | "reject") { json(StatusCode::CREATED, serde_json::from_str(RUN).unwrap()) }
                    else { json(StatusCode::TOO_MANY_REQUESTS, serde_json::json!({"code": "token_budget", "retry_at": "2030-01-01T00:00:00Z"})) };
            }
            if path.ends_with("/claim") { return json(StatusCode::OK, serde_json::from_str(TASK_OWN_CLAIM).unwrap()); }
            if path == "/repos/r/managed-job-intents" && state.mode == "reserve" {
                return json(StatusCode::SERVICE_UNAVAILABLE, serde_json::json!({"error": "secret=do-not-persist"}));
            }
            if path == "/managed-job-intents/due" {
                let run = (state.mode == "submit").then_some("run-1");
                return json(StatusCode::OK, serde_json::json!([{"id": "i", "repo_id": "r", "task_id": "t", "dedup_key": "managed:r:t", "operation_key": "managed:r:t", "profile_id": "weak", "profile_version": 1, "attempt": 1, "run_id": run, "state": "pending", "last_error": null, "lease_owner": "11111111-1111-4111-8111-111111111111"}]));
            }
            if path == "/managed-task-recoveries/due" {
                // The controller's reconcile lists recoveries next to its dispatch work (3.1,
                // REQ-MAR-002); this test is about selection/reserve/budget refusals, so the
                // stand-in answers the honest "no recovery work" list, not the catch-all map.
                return json(StatusCode::OK, serde_json::json!([]));
            }
            if path == "/repos/r/agent-runs/run-1" { return json(StatusCode::OK, serde_json::json!({"status": "created", "deployment_catalog_entity_id": "dep", "deployment_version": 1})); }
            if path.ends_with("/registry-pull-credential") { return json(StatusCode::NO_CONTENT, serde_json::Value::Null); }
            if path == "/product-process-executions/cancelling-work" || path.ends_with("/product-process-executions/pausing") {
                return json(StatusCode::OK, serde_json::json!([]));
            }
            let update: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            json(StatusCode::OK, serde_json::json!({"id": "i", "repo_id": "r", "task_id": "t", "dedup_key": "managed:r:t", "operation_key": "managed:r:t", "profile_id": "weak", "profile_version": 1, "attempt": 1, "run_id": update.get("run_id"), "state": update["state"].as_str().unwrap_or("pending"), "last_error": null, "lease_owner": "11111111-1111-4111-8111-111111111111"}))
        }
        for (mode, expected) in [("no_profile", "no_eligible_profile"), ("reserve", "reservation_failed"), ("budget", "provider_limit"),
            ("submit", "job_submit_unknown"), ("secret", "model_secret_failed"), ("reject", "job_submit_rejected")] {
            let state = Arc::new(Platform { mode, ..Default::default() });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let app = Router::new().fallback(handle).with_state(state.clone());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
            let metrics = ControllerMetrics::default();
            let mut profile = catalog_profile();
            profile.capabilities = vec!["explore".into()];
            let catalog = agent_controller_core::DispatchCatalog {
                profiles: if mode == "no_profile" { vec![] } else { vec![profile] },
                // A key in the platform SecretStore reaches the model only through the gateway, which this platform stand-in has none of: that
                // run stops with `model_secret_failed` (mode "secret"). The Job the cluster refuses is one with a key the cluster holds.
                deployments: vec![if mode == "reject" {
                    agent_controller_core::ModelDeployment { credential_ref: agent_controller_core::SecretRef { store: "kubernetes".into(), name: "model-key".into(), version: Some(1) }, ..test_deployment() }
                } else { test_deployment() }],
                runtimes: vec![agent_controller_core::ProfileRuntime { profile_id: "weak".into(), profile_version: 1, organization_id: None,
                    role: agent_controller_core::ProfileRole::Explore, deployment_id: "dep".into(), deployment_version: 1,
                    priority: 0, max_concurrency: 1, allowed_networks: vec![] }],
                ..Default::default()
            };
            metrics.catalog.seed_env(Some(catalog.clone()));
            let client = PlatformTaskClient::new(&base, "pat").unwrap();
            let plan = agent_controller_core::DispatchPlan { repo_id: "r".into(), task_id: "t".into(), operation_key: "managed:r:t".into(),
                decision: agent_controller_core::DispatchDecision::ManagedWorker, skill_tags: vec!["explore".into()] };
            if matches!(mode, "submit" | "secret" | "reject") {
                let (cluster, _) = fake_cluster(mode == "reject").await;
                if mode == "submit" {
                    reconcile_managed_intents(&client, &RecordingExecutionAdapter::default(), &cluster, &catalog, "http://worker", &metrics).await.unwrap();
                } else {
                    reconcile_managed_intents(&client, &cluster, &cluster, &catalog, "http://worker", &metrics).await.unwrap();
                }
            } else { dispatch_managed_plan(&client, &metrics, &plan).await.unwrap(); }
            let facts = state.facts.lock().unwrap();
            assert!(facts.iter().any(|fact| fact["code"] == expected), "{mode}: {facts:?}");
            assert!(!serde_json::to_string(&*facts).unwrap().contains("do-not-persist"));
            if matches!(mode, "submit" | "secret" | "reject") { assert!(facts.iter().any(|fact| fact["run_id"] == "run-1")); }
            if !matches!(mode, "secret" | "reject") { assert!(!state.calls.lock().unwrap().iter().any(|call| call.ends_with("/claim")), "no run was admitted"); }
            server.abort();
        }
    }
    const TASK_TAKEN: &str = r#"{"id":"t","status":"in_progress","claimed_by":"somebody","repository_change_id":"c","description":"d"}"#;
    const TASK_OWN_CLAIM: &str = r#"{"id":"t","status":"in_progress","claimed_by":"controller","repository_change_id":"c","description":"d"}"#;
    const RUN: &str = r#"{"id":"run-1","status":"created","grant_id":"g","grant_token":"tok"}"#;

    fn test_deployment() -> agent_controller_core::ModelDeployment {
        agent_controller_core::ModelDeployment {
            id: "dep".into(),
            version: 1,
            provider: "provider".into(),
            model_id: "model".into(),
            base_url: "http://model/v1".into(),
            compatibility_profile: "openai-chat-completions-v1".into(),
            credential_ref: agent_controller_core::SecretRef {
                store: "platform".into(),
                name: "model-key".into(),
                version: Some(1),
            },
            skills: None,
            history: None, masking: None, input_budget: None, command_output: None, unready_reason: None,
            capabilities: vec![],
            ready: true,
            max_concurrency: 1,
            request_timeout_seconds: None,
        }
    }

    /// Live stand 2026-09-25: 176 of the last 200 Agent Runs were `managed`,
    /// `cancelled`, `claim_conflict`. A task another executor (an agent through MCP)
    /// had claimed was dispatched again every cycle: a run was created, the claim
    /// lost, the run cancelled, the intent left pending. A task that is not open is
    /// not dispatched, and no run is created for it.
    #[tokio::test]
    async fn a_task_that_is_already_taken_gets_no_run_and_is_reported_as_a_claim_conflict() {
        let (base, seen) = recording_platform(vec![("GET /repos/r/tasks/t", "200 OK", TASK_TAKEN), ("GET /me", "200 OK", r#"{"subject":"controller"}"#), ("POST /repos/r/agent-runs", "201 Created", RUN)]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let error = client.prepare_managed_run("r", "t", "p", 1, &test_deployment()).await.unwrap_err();
        assert!(error.downcast_ref::<ClaimConflict>().is_some(), "{error}");
        assert!(!seen.lock().unwrap().iter().any(|r| r == "POST /repos/r/agent-runs"), "no run for a task somebody else holds: {:?}", seen.lock().unwrap());
    }

    /// SDEL L1: a change-level hold reaches the controller as an effective hold; it creates no Run, claims nothing and
    /// reports `ReleaseHeld`. An older platform omitting the field keeps the old behavior.
    #[tokio::test]
    async fn a_held_task_gets_no_run_and_is_reported_as_release_held() {
        let (base, seen) = recording_platform(vec![("GET /repos/r/tasks/t", "200 OK", TASK_HELD), ("GET /me", "200 OK", r#"{"subject":"controller"}"#), ("POST /repos/r/agent-runs", "201 Created", RUN)]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let error = client.prepare_managed_run("r", "t", "p", 1, &test_deployment()).await.unwrap_err();
        assert_eq!(start_failure_code(&error, StartDiagnosticCode::RunPreparationFailed), StartDiagnosticCode::ReleaseHeld, "{error}");
        assert!(!seen.lock().unwrap().iter().any(|r| r == "POST /repos/r/agent-runs"));
        assert!(!seen.lock().unwrap().iter().any(|r| r == "POST /repos/r/tasks/t/claim"));
    }

    #[tokio::test]
    async fn exhausted_deployment_budget_creates_no_run_and_never_claims_the_task() -> anyhow::Result<()> {
        let (base, seen) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", TASK_OPEN),
            ("POST /repos/r/agent-runs", "429 Too Many Requests", r#"{"code":"token_budget"}"#),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat")?;
        let error = match client.prepare_managed_run("r", "t", "p", 1, &test_deployment()).await {
            Ok(_) => anyhow::bail!("a budget-denied dispatch unexpectedly created a run"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("token_budget"), "preserve the budget denial reason: {error}");
        let requests = seen.lock().map_err(|error| anyhow::anyhow!("request log poisoned: {error}"))?;
        assert!(requests.iter().any(|request| request == "POST /repos/r/agent-runs"));
        assert!(!requests.iter().any(|request| request == "POST /repos/r/tasks/t/claim"), "a denied run is never followed by task claim: {requests:?}");
        Ok(())
    }

    #[tokio::test]
    async fn the_controller_does_not_classify_its_own_task_claim_as_a_claim_conflict() {
        let (base, seen) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", TASK_OWN_CLAIM),
            ("GET /me", "200 OK", r#"{"subject":"controller"}"#),
            ("POST /repos/r/agent-runs", "201 Created", RUN),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let error = client.prepare_managed_run("r", "t", "p", 1, &test_deployment()).await.unwrap_err();
        assert!(error.downcast_ref::<ClaimConflict>().is_none(), "the current controller owns this claim: {error}");
        assert!(!seen.lock().unwrap().iter().any(|r| r == "POST /repos/r/agent-runs"), "do not create a duplicate run for an existing own claim");
    }

    #[tokio::test]
    async fn losing_the_claim_race_cancels_the_created_run_and_is_a_claim_conflict() {
        let (base, seen) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", TASK_OPEN),
            ("POST /repos/r/agent-runs", "201 Created", RUN),
            ("POST /repos/r/tasks/t/claim", "409 Conflict", "{}"),
            ("POST /repos/r/agent-runs/run-1/transition", "200 OK", "{}"),
        ])
        .await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let error = client.prepare_managed_run("r", "t", "p", 1, &test_deployment()).await.unwrap_err();
        assert!(error.downcast_ref::<ClaimConflict>().is_some(), "a 409 on the claim is a claim conflict: {error}");
        assert!(seen.lock().unwrap().iter().any(|r| r == "POST /repos/r/agent-runs/run-1/transition"), "the run created for the lost race is cancelled: {:?}", seen.lock().unwrap());
    }

    /// agent-coding-iteration 4.6 (REQ-ACI-017): the platform may end a profile's share of the chain
    /// early -- two refused plans in a row -- so the controller offers the escalation profile with
    /// every reservation, not only once the current profile's attempts are spent.
    #[tokio::test]
    async fn escalation_is_offered_before_the_profile_attempts_are_spent() {
        let profile = |id: &str, depth: u32, rounds: u32, tool_calls: u32| agent_controller_core::AgentProfile { unready_reason: None,
            id: id.into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: depth, advisor_consultations_per_attempt: 0, max_model_rounds: rounds, max_tool_calls: tool_calls, budget_source: agent_controller_core::ProfileBudgetSource::Profile, process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let runtime = |id: &str, priority: i32| agent_controller_core::ProfileRuntime {
            profile_id: id.into(), profile_version: 1, role: agent_controller_core::ProfileRole::Coding,
            organization_id: None,
            deployment_id: "model".into(), deployment_version: 1, priority, max_concurrency: 1, allowed_networks: Vec::new(),
        };
        let catalog = agent_controller_core::DispatchCatalog {
            stack_dictionaries: Default::default(),
            profiles: vec![profile("weak", 1, 32, 256), profile("strong", 0, 64, 256)],
            processes: Vec::new(),
            deployments: vec![agent_controller_core::ModelDeployment {
                id: "model".into(), version: 1, provider: "openai-compatible".into(), model_id: "model".into(),
                base_url: "https://model.internal/v1".into(), compatibility_profile: "openai-chat-completions-v1".into(),
                credential_ref: agent_controller_core::SecretRef { store: "kubernetes".into(), name: "model-credentials".into(), version: Some(1) },
                capabilities: vec!["streaming".into(), "tool_calling".into()], ready: true, unready_reason: None, max_concurrency: 1, skills: None, history: None, masking: None, input_budget: None, command_output: None,
             request_timeout_seconds: None, }],
            runtimes: vec![runtime("weak", 1), runtime("strong", 2)],
            assignments: Vec::new(),
        };
        let (base, _) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", TASK_TAKEN),
            ("GET /repos/r", "200 OK", r#"{"id":"r","org_id":null}"#),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let retry = ManagedJobRetry {
            id: "retry-1".into(), intent_id: "i".into(), repo_id: "r".into(), task_id: "t".into(), attempt: 2,
            parent_run_id: "run-1".into(), child_run_id: "run-2".into(), operation_key: "o".into(),
            profile_id: "weak".into(), profile_version: 1, profile_attempt: 2, escalation_level: 0,
            root_profile_id: "weak".into(), root_profile_version: 1, state: "job_created".into(), last_error: None, active_time_remaining_seconds: None, process: None,
        };
        let offered = escalation_candidate(&client, &catalog, &retry).await.unwrap();
        assert_eq!(offered.map(|(id, version, _)| (id, version)), Some(("strong".to_owned(), 1)));

        let mut wildcard_catalog = catalog.clone();
        wildcard_catalog.profiles.iter_mut().find(|profile| profile.id == "strong").unwrap().allowed_tools = vec!["*".into()];
        let review_fix_task = r#"{"id":"t","status":"in_progress","claimed_by":"somebody","repository_change_id":"c","description":"d","skill_tags":["ai-review-fix"]}"#;
        let (base, _) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", review_fix_task),
            ("GET /repos/r", "200 OK", r#"{"id":"r","org_id":null}"#),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        assert_eq!(escalation_candidate(&client, &wildcard_catalog, &retry).await.unwrap(), None,
            "review-fix escalation must omit a profile whose only permission is wildcard");
    }

    /// REQ-MAR-016: an escalation MUST be a profile with a raised budget -- "more strong model and
    /// a raised budget" is half operator configuration (the model is theirs to pick) and half a
    /// checkable fact: the candidate's pinned model-round budget is strictly higher than the
    /// exhausted profile's and its tool-call budget is not lower. A candidate with the same or a
    /// smaller budget is not offered: escalating to it would repeat the exhausted budget under a
    /// new name.
    #[tokio::test]
    async fn an_escalation_candidate_must_carry_a_raised_budget() {
        let profile = |id: &str, depth: u32, rounds: u32, tool_calls: u32| agent_controller_core::AgentProfile { unready_reason: None,
            id: id.into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: depth, advisor_consultations_per_attempt: 0, max_model_rounds: rounds, max_tool_calls: tool_calls, budget_source: agent_controller_core::ProfileBudgetSource::Profile, process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let runtime = |id: &str| agent_controller_core::ProfileRuntime {
            profile_id: id.into(), profile_version: 1, role: agent_controller_core::ProfileRole::Coding,
            organization_id: None,
            deployment_id: "model".into(), deployment_version: 1, priority: 2, max_concurrency: 1, allowed_networks: Vec::new(),
        };
        let deployment = || agent_controller_core::ModelDeployment {
            id: "model".into(), version: 1, provider: "openai-compatible".into(), model_id: "model".into(),
            base_url: "https://model.internal/v1".into(), compatibility_profile: "openai-chat-completions-v1".into(),
            credential_ref: agent_controller_core::SecretRef { store: "kubernetes".into(), name: "model-credentials".into(), version: Some(1) },
            capabilities: vec!["streaming".into(), "tool_calling".into()], ready: true, unready_reason: None, max_concurrency: 1, skills: None, history: None, masking: None, input_budget: None, command_output: None,
            request_timeout_seconds: None,
        };
        let catalog_of = |candidate: agent_controller_core::AgentProfile| {
            let candidate_id = candidate.id.clone();
            agent_controller_core::DispatchCatalog {
            stack_dictionaries: Default::default(),
            profiles: vec![profile("weak", 1, 32, 256), candidate],
            processes: Vec::new(),
            deployments: vec![deployment()],
            runtimes: vec![runtime("weak"), runtime(candidate_id.as_str())],
            assignments: Vec::new(),
        }
        };
        let (base, _) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", TASK_TAKEN),
            ("GET /repos/r", "200 OK", r#"{"id":"r","org_id":null}"#),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let retry = ManagedJobRetry {
            id: "retry-1".into(), intent_id: "i".into(), repo_id: "r".into(), task_id: "t".into(), attempt: 2,
            parent_run_id: "run-1".into(), child_run_id: "run-2".into(), operation_key: "o".into(),
            profile_id: "weak".into(), profile_version: 1, profile_attempt: 2, escalation_level: 0,
            root_profile_id: "weak".into(), root_profile_version: 1, state: "job_created".into(), last_error: None, active_time_remaining_seconds: None, process: None,
        };
        for (label, candidate, expected) in [
            ("the same rounds budget is not an escalation", profile("same-budget", 0, 32, 256), false),
            ("a smaller budget is a demotion, not an escalation", profile("smaller", 0, 16, 128), false),
            ("higher rounds but fewer tool calls is not an escalation", profile("thin-tools", 0, 64, 128), false),
            ("strictly higher rounds with the same tool calls is", profile("strong", 0, 64, 256), true),
            ("strictly higher rounds and tool calls is", profile("strong-both", 0, 64, 512), true),
        ] {
            let candidate_id = candidate.id.clone();
            let offered = escalation_candidate(&client, &catalog_of(candidate), &retry).await.unwrap();
            assert_eq!(offered.is_some(), expected, "{label} ({candidate_id}): {:?}", offered);
        }
    }

    const INTENT: &str = r#"{"id":"i","repo_id":"r","task_id":"t","dedup_key":"d","operation_key":"o","profile_id":"p","profile_version":1,"attempt":1,"run_id":"run-1","state":"blocked","last_error":"x"}"#;

    fn intent_with_run() -> ManagedJobIntent {
        let mut intent: ManagedJobIntent = serde_json::from_str(&INTENT.replace(r#""state":"blocked""#, r#""state":"run_created""#)).unwrap();
        intent.lease_owner = Some("lease".into());
        intent
    }

    fn cache_intent_lease(client: &PlatformTaskClient, intent: ManagedJobIntent) {
        client.intent_leases.lock().unwrap().insert(intent.id.clone(), intent);
    }

    /// Live stand 2026-09-30: a run created two minutes before a controller restart never got its
    /// Job; its grant token exists only in the response that created the run, so every sweep failed
    /// with "grant Secret is missing" and the intent held the profile's only slot -- even after a
    /// person cancelled the run. A run that already ended ends its intent visibly.
    #[tokio::test]
    async fn an_intent_whose_run_already_ended_is_blocked_instead_of_retried_forever() {
        let (base, seen) = recording_platform(vec![
            ("GET /repos/r/agent-runs/run-1", "200 OK", r#"{"status":"cancelled","outcome":"cancelled"}"#),
            ("POST /repos/r/managed-job-intents/i", "200 OK", INTENT),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let intent = intent_with_run();
        cache_intent_lease(&client, intent.clone());
        assert!(end_intent_whose_run_cannot_start(&client, &intent, "run-1", None).await.unwrap());
        assert!(seen.lock().unwrap().iter().any(|r| r == "POST /repos/r/managed-job-intents/i"), "{:?}", seen.lock().unwrap());

        let (base, seen) = recording_platform(vec![("GET /repos/r/agent-runs/run-1", "200 OK", r#"{"status":"created"}"#)]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        assert!(!end_intent_whose_run_cannot_start(&client, &intent_with_run(), "run-1", None).await.unwrap(), "a run that can still start keeps its intent due");
        assert!(!seen.lock().unwrap().iter().any(|r| r.starts_with("POST")), "{:?}", seen.lock().unwrap());
    }

    /// The lost grant itself: the run is cancelled and the intent blocked, so the slot is freed on
    /// the sweep that finds the loss rather than never.
    #[tokio::test]
    async fn a_run_whose_grant_was_lost_with_a_restart_is_cancelled_and_its_intent_blocked() {
        let (base, seen) = recording_platform(vec![
            ("POST /repos/r/agent-runs/run-1/transition", "200 OK", "{}"),
            ("POST /repos/r/managed-job-intents/i", "200 OK", INTENT),
        ]).await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        cache_intent_lease(&client, intent_with_run());
        let lost = anyhow::Error::new(GrantLostAfterRestart).context("create managed Job");
        assert!(end_intent_whose_run_cannot_start(&client, &intent_with_run(), "run-1", Some(&lost)).await.unwrap());
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen, vec!["POST /repos/r/agent-runs/run-1/transition".to_owned(), "POST /repos/r/managed-job-intents/i".to_owned()]);
    }

    #[tokio::test]
    async fn a_claim_that_fails_for_another_reason_is_not_a_claim_conflict() {
        let (base, _) = recording_platform(vec![
            ("GET /repos/r/tasks/t", "200 OK", TASK_OPEN),
            ("POST /repos/r/agent-runs", "201 Created", RUN),
            ("POST /repos/r/tasks/t/claim", "500 Internal Server Error", "{}"),
            ("POST /repos/r/agent-runs/run-1/transition", "200 OK", "{}"),
        ])
        .await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let error = client.prepare_managed_run("r", "t", "p", 1, &test_deployment()).await.unwrap_err();
        assert!(error.downcast_ref::<ClaimConflict>().is_none(), "{error}");
    }

    #[tokio::test]
    async fn a_claim_conflict_ends_the_intent_and_any_other_error_leaves_it_alone() {
        let (base, seen) = recording_platform(vec![(
            "POST /repos/r/managed-job-intents/i",
            "200 OK",
            r#"{"id":"i","repo_id":"r","task_id":"t","dedup_key":"d","operation_key":"o","profile_id":"p","profile_version":1,"attempt":1,"run_id":null,"state":"blocked","last_error":"x"}"#,
        )])
        .await;
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        cache_intent_lease(&client, intent_with_run());
        assert!(block_intent_on_claim_conflict(&client, "r", "i", &anyhow::Error::new(ClaimConflict)).await);
        assert_eq!(seen.lock().unwrap().iter().filter(|r| *r == "POST /repos/r/managed-job-intents/i").count(), 1, "the intent is moved to blocked");
        assert!(!block_intent_on_claim_conflict(&client, "r", "i", &anyhow::anyhow!("HTTP 500")).await, "another error is not handled here");
        assert_eq!(seen.lock().unwrap().len(), 1, "and asks the platform for nothing");
    }

    fn deployment_for_test(compatibility_profile: &str) -> agent_controller_core::ModelDeployment {
        serde_json::from_value(serde_json::json!({
            "id": "qwen", "version": 3, "provider": "openai-compatible", "model_id": "qwen2.5-coder:7b-instruct",
            "base_url": "http://qwen-ollama:11434/v1", "compatibility_profile": compatibility_profile,
            "credential_ref": {"store": "kubernetes", "name": "model-key", "version": 1},
            "skills": {"max_chars": 4000, "form": "json-call"}, "ready": true, "max_concurrency": 1
        }))
        .unwrap()
    }

    /// The environment the controller ran with when the tool-call mode went
    /// wrong on the stand: it said `standard`, the catalog said Ollama JSON.
    fn stale_env(name: &str) -> Option<String> {
        match name {
            "APP_WORKER_REPOSITORY_URL" => Some("https://platform/repo.git".into()),
            "APP_WORKER_CHECK_COMMAND" => Some("git diff --check".into()),
            "APP_WORKER_MODEL_TOOL_CALL_MODE" => Some("standard".into()),
            "APP_WORKER_MODEL_URL" => Some("http://stale-url/v1".into()),
            "APP_WORKER_MODEL_ID" => Some("stale-model".into()),
            "APP_WORKER_MODEL_SECRET_NAME" => Some("stale-secret".into()),
            _ => None,
        }
    }

    /// Ops task `8f086792`: the hard cap of a command is the controller's setting (`APP_WORKER_COMMAND_HARD_CAP_SECONDS`), sent to the Job only when
    /// it is set, and a value that is not a whole number above zero stops the controller instead of the worker at its start.
    #[test]
    fn a_job_gets_the_command_hard_cap_of_the_controller_and_none_without_one() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-hard-cap".into(),
            operation_key: "managed:repo:hard-cap".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let env_with = |hard_cap: Option<&'static str>| {
            move |name: &str| if name == "APP_WORKER_COMMAND_HARD_CAP_SECONDS" { hard_cap.map(str::to_owned) } else { stale_env(name) }
        };
        let job_env = |hard_cap: Option<&'static str>| {
            let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("ollama-json-content-v1"), &env_with(hard_cap)).unwrap();
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        assert!(!job_env(None).iter().any(|e| e["name"] == "AGENT_WORKER_COMMAND_HARD_CAP_SECONDS"), "no setting, no variable");
        let env = job_env(Some("7200"));
        let value = env.iter().find(|e| e["name"] == "AGENT_WORKER_COMMAND_HARD_CAP_SECONDS").expect("the setting must reach the Job")["value"].as_str().unwrap().to_owned();
        assert_eq!(value, "7200");
        for bad in ["0", "-5", "an hour", "1.5"] {
            let error = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("ollama-json-content-v1"), &env_with(Some(bad))).unwrap_err();
            assert!(error.to_string().contains("APP_WORKER_COMMAND_HARD_CAP_SECONDS"), "{bad}: {error}");
        }
    }

    #[test]
    fn a_job_takes_the_tool_call_mode_from_the_deployment_not_from_the_controllers_environment() {
        for (profile, want) in [("ollama-json-content-v1", "ollama-json-content"), ("openai-chat-completions-v1", "standard")] {
            let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test(profile), &stale_env).unwrap();
            assert_eq!(config.model_tool_call_mode, want, "{profile}");
        }
        // The same environment, a different deployment: the environment's `standard` must not win.
        let env_json = |name: &str| if name == "APP_WORKER_MODEL_TOOL_CALL_MODE" { Some("ollama-json-content".to_owned()) } else { stale_env(name) };
        let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("openai-chat-completions-v1"), &env_json).unwrap();
        assert_eq!(config.model_tool_call_mode, "standard");
    }

    #[test]
    fn an_unknown_compatibility_profile_is_refused_not_guessed() {
        let error = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("magic-v9"), &stale_env).unwrap_err();
        assert!(error.to_string().contains("magic-v9"), "{error}");
    }

    #[test]
    fn what_the_deployment_states_is_not_asked_of_the_environment() {
        // No model variables at all: everything model-related comes from the deployment version.
        let env = |name: &str| match name {
            "APP_WORKER_REPOSITORY_URL" => Some("https://platform/repo.git".to_owned()),
            "APP_WORKER_CHECK_COMMAND" => Some("git diff --check".to_owned()),
            _ => None,
        };
        let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("ollama-json-content-v1"), &env).unwrap();
        assert_eq!((config.model_id.as_str(), config.model_url.as_str(), config.model_secret_name.as_str()), ("qwen2.5-coder:7b-instruct", "http://qwen-ollama:11434/v1", "model-key"));
        assert_eq!(config.deployment_trace.as_deref(), Some("qwen@3"));
        assert!(config.skills.as_deref().is_some_and(|s| s.contains("json-call")));
        // ...while a coding worker without a deployment still needs them.
        assert!(ManagedWorkerConfig::build("https://p", Some("do it"), &env, None).is_err());
    }

    /// The coding agent works on the repository of its task: the address and the branch come from what the platform
    /// says of the repository (its path and HEAD), whatever the controller's environment names, and a repository the
    /// platform cannot tell is an error, not a fall back to some other repository.
    #[tokio::test]
    async fn the_worker_clones_the_repository_of_its_task() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request_line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_owned();
                let (status, body) = match request_line.split(' ').nth(1).unwrap_or_default() {
                    "/repos/web" => ("200 OK", r#"{"id":"web","path":"web","clone_path":"acme/web","default_branch":"main"}"#),
                    "/repos/unborn" => ("200 OK", r#"{"id":"unborn","path":"empty","clone_path":"/acme/empty/"}"#),
                    "/repos/nopath" => ("200 OK", r#"{"id":"nopath","path":"bare","clone_path":""}"#),
                    "/repos/oldserver" => ("200 OK", r#"{"id":"oldserver","path":"web"}"#),
                    _ => ("404 Not Found", "{}"),
                };
                let _ = socket.write_all(format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();

        let web = client.repository_checkout("web", "https://platform.internal:8080/").await.unwrap();
        assert_eq!((web.clone_url.as_str(), web.base_ref.as_deref()), ("https://platform.internal:8080/acme/web.git", Some("main")), "the task's repository, not the environment's");
        let unborn = client.repository_checkout("unborn", "https://platform.internal:8080").await.unwrap();
        assert_eq!((unborn.clone_url.as_str(), unborn.base_ref), ("https://platform.internal:8080/acme/empty.git", None), "no HEAD: no branch is invented");
        assert!(client.repository_checkout("nopath", "https://p").await.is_err(), "a repository without a clone path cannot be cloned");
        assert!(client.repository_checkout("oldserver", "https://p").await.is_err(), "the bare `path` is not an address: a server that gives no clone_path is refused, not guessed");
        assert!(client.repository_checkout("missing", "https://p").await.unwrap_err().to_string().contains("404"), "an unknown repository is an error");
    }

    /// A deployment no longer has to name the repository: the controller finds it per task.
    #[test]
    fn a_coding_worker_config_does_not_require_a_repository_in_the_environment() {
        let env = |name: &str| match name {
            "APP_WORKER_CHECK_COMMAND" => Some("git diff --check".to_owned()),
            _ => None,
        };
        let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("ollama-json-content-v1"), &env).unwrap();
        assert_eq!(config.repository_url, "", "nothing from the environment stands for the task's repository");
    }

    /// A question asked while another explore Job runs used to be dropped: the
    /// platform answers 409 "at capacity" and the controller gave the event up, so
    /// the task stayed open for good. The controller now recognises exactly that
    /// answer, and waits a bounded time for a free slot (explore only).
    #[tokio::test]
    async fn a_reserve_that_is_refused_for_capacity_is_told_apart_from_any_other_refusal() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let (status, body) = if head.contains("/repos/full/") {
                        ("409 Conflict", r#"{"error":"profile p@1 is at capacity (1/1)"}"#)
                    } else if head.contains("/repos/other/") {
                        ("409 Conflict", r#"{"error":"the dedup key belongs to another task"}"#)
                    } else {
                        ("200 OK", r#"{"id":"i","repo_id":"ok","task_id":"t","dedup_key":"d","operation_key":"o","profile_id":"p","profile_version":1,"attempt":1,"run_id":null,"state":"pending","last_error":null}"#)
                    };
                    let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let plan = |repo: &str| agent_controller_core::DispatchPlan { repo_id: repo.into(), task_id: "t".into(), operation_key: "k".into(), decision: agent_controller_core::DispatchDecision::ManagedWorker, skill_tags: vec!["explore".into()] };
        let profile: agent_controller_core::AgentProfile = serde_json::from_value(serde_json::json!({"id": "p", "version": 1, "ready": true, "capabilities": ["explore"], "isolation": "standard", "image_digest": "i", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).unwrap();
        let explanation = serde_json::json!({});
        let full = client.reserve_managed_intent(&plan("full"), &profile, 1, &explanation, None, None).await.unwrap_err();
        assert!(full.downcast_ref::<ProfileAtCapacity>().is_some(), "a 409 that says the profile is at capacity: {full}");
        let other = client.reserve_managed_intent(&plan("other"), &profile, 1, &explanation, None, None).await.unwrap_err();
        assert!(other.downcast_ref::<ProfileAtCapacity>().is_none(), "another 409 must not be waited on: {other}");
        assert!(client.reserve_managed_intent(&plan("ok"), &profile, 1, &explanation, None, None).await.is_ok());
    }

    #[tokio::test]
    async fn waiting_for_capacity_retries_until_a_slot_frees_and_gives_up_after_the_bound() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let attempts = AtomicUsize::new(0);
        let freed_on_third = wait_for_capacity(|| async {
            if attempts.fetch_add(1, Ordering::SeqCst) < 2 { Err(anyhow::Error::new(ProfileAtCapacity)) } else { Ok("reserved") }
        }, Duration::from_millis(10), Duration::from_secs(5)).await;
        assert_eq!(freed_on_third.unwrap(), "reserved");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);

        let started = std::time::Instant::now();
        let never = AtomicUsize::new(0);
        let gave_up: anyhow::Result<()> = wait_for_capacity(|| async { never.fetch_add(1, Ordering::SeqCst); Err(anyhow::Error::new(ProfileAtCapacity)) }, Duration::from_millis(10), Duration::from_millis(100)).await;
        assert!(gave_up.unwrap_err().downcast_ref::<ProfileAtCapacity>().is_some(), "after the bound the caller still sees why");
        assert!(started.elapsed() <= Duration::from_secs(2), "the wait is bounded: {:?}", started.elapsed());
        assert!(never.load(Ordering::SeqCst) >= 2, "it did retry");

        let other_calls = AtomicUsize::new(0);
        let failed: anyhow::Result<()> = wait_for_capacity(|| async { other_calls.fetch_add(1, Ordering::SeqCst); Err(anyhow::anyhow!("HTTP 500")) }, Duration::from_millis(10), Duration::from_secs(5)).await;
        assert!(failed.is_err());
        assert_eq!(other_calls.load(Ordering::SeqCst), 1, "any other failure returns at once");
    }

    #[test]
    fn only_explore_waits_for_capacity_and_coding_is_dispatched_as_before() {
        assert_eq!(capacity_wait_for(agent_controller_core::ProfileRole::Coding, &|_| None), Duration::ZERO);
        assert!(capacity_wait_for(agent_controller_core::ProfileRole::Explore, &|_| None) > Duration::ZERO);
        assert_eq!(capacity_wait_for(agent_controller_core::ProfileRole::Explore, &|name| (name == "APP_AGENT_CONTROLLER_EXPLORE_CAPACITY_WAIT_SECS").then(|| "45".to_owned())), Duration::from_secs(45));
        assert_eq!(capacity_wait_for(agent_controller_core::ProfileRole::Explore, &|name| (name == "APP_AGENT_CONTROLLER_EXPLORE_CAPACITY_WAIT_SECS").then(|| "0".to_owned())), Duration::ZERO, "0 switches the wait off");
    }

    #[tokio::test]
    async fn the_repositorys_organization_is_looked_up_so_organization_rules_can_match() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                    let (status, body) = match path.as_str() {
                        "/repos/in-org" => ("200 OK", r#"{"id":"in-org","org_id":"org-7"}"#),
                        "/repos/loose" => ("200 OK", r#"{"id":"loose","org_id":null}"#),
                        _ => ("404 Not Found", "{}"),
                    };
                    let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        assert_eq!(client.repository_org_id("in-org").await.unwrap().as_deref(), Some("org-7"));
        assert_eq!(client.repository_org_id("loose").await.unwrap(), None, "a repository outside any organization");
        assert!(client.repository_org_id("nope").await.is_err(), "an unknown repository is an error, not a silent None");
    }

    /// REQ-ARI-008: the credentials of the registry of the run's image are asked of the platform for this run; `204` is an anonymous registry
    /// (`None`), a refusal is an error that names the run and the status and holds nothing the platform said, and the password is not in what
    /// a log line can print.
    #[tokio::test]
    async fn the_registry_credentials_are_fetched_for_the_run_and_a_refusal_carries_no_value() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_string();
                    log.lock().unwrap().push(head.clone());
                    let (status, body) = if head.starts_with("POST /repos/r1/agent-runs/locked/registry-pull-credential ") {
                        ("200 OK", r#"{"registry_host":"registry.corp:5000","username":"puller","password":"pw:with:colons"}"#)
                    } else if head.starts_with("POST /repos/r1/agent-runs/open/registry-pull-credential ") {
                        ("204 No Content", "")
                    } else {
                        ("409 Conflict", r#"{"error":"the platform said pw-leak-canary"}"#)
                    };
                    let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let credential = client.registry_pull_credential("r1", "locked").await.unwrap().expect("a registry with credentials gives them");
        assert_eq!((credential.registry_host.as_str(), credential.username.as_str(), credential.password.as_str()), ("registry.corp:5000", "puller", "pw:with:colons"));
        assert!(!format!("{credential:?}").contains("pw:with:colons"), "the password is not printed by Debug: {credential:?}");
        assert!(client.registry_pull_credential("r1", "open").await.unwrap().is_none(), "an anonymous registry gives nothing");
        let error = client.registry_pull_credential("r1", "ended").await.unwrap_err().to_string();
        assert!(error.contains("409") && error.contains("ended") && !error.contains("pw-leak-canary"), "{error}");
        let request = seen.lock().unwrap()[0].to_lowercase();
        assert!(request.contains("authorization: basic"), "{request}");
    }

    /// A refusal of the platform to issue registry credentials reaches the log and the managed intent with its cause: the status of the answer
    /// is in the text, not hidden behind the outermost context of the startup failure.
    #[tokio::test]
    async fn a_startup_failure_is_reported_with_the_refusal_of_the_platform_that_caused_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    let reply = "HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        let error = client.registry_pull_credential("r1", "run-1").await.unwrap_err().context(StartFailure(StartDiagnosticCode::PullSecretFailed));
        let text = startup_failure_text(&error);
        assert!(text.contains("PullSecretFailed") && text.contains("403") && text.contains("run-1"), "{text}");
        assert!(!error.to_string().contains("403"), "the outermost context alone is what hid the cause: {error}");
    }

    /// REQ-ARI-008: the pull Secret is a `kubernetes.io/dockerconfigjson` for the registry host the image names, with the user, the password and
    /// the `auth` form; it carries a label of its own (the run Secret's lookup refuses a second Secret under its label); the Pod uses it through
    /// `imagePullSecrets` only when there is one; and the password is in the Secret and nowhere in the Job.
    #[test]
    fn the_pull_secret_is_a_dockerconfigjson_for_the_images_host_and_the_job_names_it_without_holding_the_password() {
        use base64::Engine;
        let credential = RegistryPullCredential { registry_host: "registry.corp:5000".into(), username: "puller".into(), password: "pw:with:colons".into() };
        let name = pull_secret_name("run-1");
        let secret = pull_secret_manifest(&name, "run-1", &credential);
        assert_eq!((secret["type"].as_str(), secret["kind"].as_str(), secret["immutable"].as_bool()), (Some("kubernetes.io/dockerconfigjson"), Some("Secret"), Some(true)));
        let docker_config: serde_json::Value = serde_json::from_str(secret["stringData"][".dockerconfigjson"].as_str().unwrap()).unwrap();
        let entry = &docker_config["auths"]["registry.corp:5000"];
        assert_eq!((entry["username"].as_str(), entry["password"].as_str()), (Some("puller"), Some("pw:with:colons")));
        let auth = base64::engine::general_purpose::STANDARD.decode(entry["auth"].as_str().unwrap()).unwrap();
        assert_eq!(String::from_utf8(auth).unwrap(), "puller:pw:with:colons");
        assert_eq!(docker_config["auths"].as_object().unwrap().len(), 1, "only the host of the image");
        let labels = secret["metadata"]["labels"].as_object().unwrap();
        assert!(labels.contains_key("platform.example/managed-pull-run") && !labels.contains_key("platform.example/managed-run"), "{labels:?}");
        assert_ne!(name, format!("agent-managed-run-{}", label_value("run-1")), "a Secret of its own, not the run Secret");

        let spec = test_job_spec();
        let config = test_worker_config();
        let manifest = |pull: Option<&str>| serde_json::to_value(with_image_pull_secret(job_manifest_for_run(&spec, "agent-managed-run-1", "repo-1", "run-1", "task-1", "change-1", &config), pull)).unwrap();
        assert_eq!(manifest(Some(&name))["spec"]["template"]["spec"]["imagePullSecrets"], serde_json::json!([{"name": name}]));
        assert!(manifest(None)["spec"]["template"]["spec"].get("imagePullSecrets").is_none(), "an anonymous registry changes nothing in the Job");
        let job = serde_json::to_string(&manifest(Some(&name))).unwrap();
        assert!(!job.contains("pw:with:colons") && !job.contains("puller"), "the credentials are in the Secret, not in the Job: {job}");
    }

    #[tokio::test]
    async fn creating_a_managed_run_pins_the_selected_deployment_and_secret_reference() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let request = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let captured = request.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 4096];
            let count = socket.read(&mut buffer).await.unwrap();
            *captured.lock().unwrap() = String::from_utf8_lossy(&buffer[..count]).into_owned();
            let body = RUN;
            let response = format!(
                "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let deployment = test_deployment();
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        client
            .create_agent_run("repo", "task", Some("change"), None, None, "profile", 7, &deployment)
            .await
            .unwrap();

        let request = request.lock().unwrap().clone();
        let body = request.split("\r\n\r\n").nth(1).unwrap_or_default();
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["profile_id"], "profile");
        assert_eq!(body["profile_version"], 7);
        assert_eq!(body["deployment_id"], deployment.id);
        assert_eq!(body["deployment_version"], deployment.version);
        assert_eq!(body["model_secret_store"], "platform");
        assert_eq!(body["model_secret_name"], "model-key");
        assert_eq!(body["model_secret_version"], 1);
    }

    #[test]
    fn the_run_secret_carries_the_grant_and_no_provider_key() {
        let secret = managed_run_secret("agent-managed-run-r", "r", "grant");
        assert_eq!(secret["stringData"], serde_json::json!({"token": "grant"}));
        assert_eq!(secret["immutable"], true);
        // The cleanup selects the Secret by this label; the grant must go with it.
        assert_eq!(secret["metadata"]["labels"]["platform.example/managed-run"], "r");
    }

    #[test]
    fn a_platform_held_key_is_accepted_and_an_unknown_store_is_still_refused() {
        let mut deployment = deployment_for_test("openai-chat-completions-v1");
        deployment.credential_ref.store = "platform".into();
        assert!(ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment, &stale_env).is_ok());
        deployment.credential_ref.store = "vault".into();
        let error = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment, &stale_env).unwrap_err().to_string();
        assert!(error.contains("unsupported credential store vault"), "{error}");
    }

    /// The controller's dispatch, given the organization the lookup returns,
    /// honours an organization-scoped rule; given `None` it never could.
    #[test]
    fn an_organization_scoped_allow_matches_only_when_the_organization_is_known() {
        let catalog: agent_controller_core::DispatchCatalog = serde_json::from_value(serde_json::json!({
            "profiles": [{"id": "p", "version": 1, "ready": true, "capabilities": ["explore"], "isolation": "standard", "image_digest": "i", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60}],
            "deployments": [{"id": "d", "version": 1, "provider": "openai-compatible", "model_id": "m", "base_url": "http://x/v1", "compatibility_profile": "ollama-json-content-v1", "credential_ref": {"store": "kubernetes", "name": "k"}, "ready": true, "max_concurrency": 1}],
            "runtimes": [{"profile_id": "p", "profile_version": 1, "role": "explore", "deployment_id": "d", "deployment_version": 1, "priority": 1, "max_concurrency": 1}],
            "assignments": [{"profile_id": "p", "profile_version": 1, "scope": {"kind": "organization", "organization_id": "org-7"}, "effect": "allow"}]
        })).unwrap();
        let request = |organization_id: Option<&str>| agent_controller_core::DispatchRequest {
            repo_id: "r".into(),
            organization_id: organization_id.map(str::to_owned),
            role: agent_controller_core::ProfileRole::Explore,
            requirements: agent_controller_core::TaskRequirements { required_capabilities: vec!["explore".into()], optional_capabilities: vec![], minimum_isolation: agent_controller_core::IsolationClass::Standard },
            in_flight: std::collections::BTreeMap::new(),
        };
        assert!(catalog.dispatch(&request(Some("org-7"))).is_ok());
        assert!(catalog.dispatch(&request(None)).is_err(), "with the organization unknown the rule cannot match: this was the bug");
        assert!(catalog.dispatch(&request(Some("org-8"))).is_err());
    }

    #[test]
    fn explore_tag_selects_explore_worker_and_defaults_to_coding() {
        assert_eq!(
            dispatch_role(&["explore".into(), "rust".into()]),
            agent_controller_core::ProfileRole::Explore
        );
        assert_eq!(
            dispatch_role(&[" Explore ".into()]),
            agent_controller_core::ProfileRole::Explore
        );
        assert_eq!(
            dispatch_role(&["coding".into()]),
            agent_controller_core::ProfileRole::Coding
        );
    }

    #[test]
    fn task_skill_tags_are_optional_hints_and_never_required_capabilities() {
        let requirements = task_requirements_from_tags(&agent_controller_core::DispatchCatalog::default(), None, &[
            "rust".into(),
            "privileged-secret-reader".into(),
            "  ".into(),
        ]);
        assert!(requirements.required_capabilities.is_empty());
        assert_eq!(requirements.optional_capabilities, ["rust", "privileged-secret-reader"]);
    }

    #[test]
    fn a_named_agent_tag_is_a_required_capability_and_agent_managed_is_not() {
        let requirements = task_requirements_from_tags(&agent_controller_core::DispatchCatalog::default(), None, &[
            "agent:deepseek-v4-pro".into(),
            "Agent:Managed".into(),
            "coding".into(),
            "rust".into(),
        ]);
        assert_eq!(requirements.required_capabilities, ["agent:deepseek-v4-pro"]);
        assert_eq!(requirements.optional_capabilities, ["coding", "rust"], "agent tags are not optional hints");
    }

    #[test]
    fn explore_role_puts_explore_mode_in_the_job_env() {
        use agent_controller_core::ProfileRole;
        assert_eq!(worker_mode_for(ProfileRole::Explore), "explore");
        assert_eq!(worker_mode_for(ProfileRole::Coding), "coding");
        assert_eq!(worker_mode_for(ProfileRole::Reviewer), "review", "the reviewer role gets its own read-only worker mode, never coding");
        assert_eq!(worker_mode_for(ProfileRole::Supervisor), "review", "the synthesizer uses the same read-only worker mode");
    }

    fn recovery_worker_config(recovery: &ResumedAgentRun) -> ManagedWorkerConfig {
        ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(),
            repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: recovery.workspace.branch.clone(),
            publish_base_ref: "master".into(), review_fix: None, review_fix_expected: false,
            model_url: "https://model.internal/v1".into(),
            model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(),
            model_secret_key: "api_key".into(),
            task_prompt: recovery.task_prompt.clone(),
            check_command: "cargo test".into(),
            compile_check_command: String::new(),
            allowed_commands: "cargo,git".into(),
            command_timeout_seconds: "300".into(), command_hard_cap_seconds: None,
            tls_insecure: "false".into(),
            model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180, max_model_rounds: 32, max_tool_calls: 256,
            worker_mode: "coding".into(),
            skills: None,
            stage_skillsets: None, review_instructions: String::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None,
            process: None, advisor: None,
            validation_image: None,
            evidence_test_command: None,
            deployment_trace: None, gateway_url: None, gateway_mode: None,
        }
    }

    /// REQ-ACI-016: the advisor of a run is the deployment its profile names, only for a coding run, only
    /// when the profile allows a consultation, and only when that deployment is in the catalog and ready.
    /// Anything else is no advisor -- never another model picked in its place.
    #[test]
    fn the_advisor_is_the_profiles_named_ready_deployment_for_a_coding_run_only() {
        use agent_controller_core::{DispatchCatalog, ProfileRole};
        let mut strong = test_deployment();
        strong.id = "strong".into();
        let catalog = DispatchCatalog { deployments: vec![test_deployment(), strong.clone()], ..Default::default() };
        let profile = |name: Option<&str>, consultations: u32| agent_controller_core::AgentProfile {
            advisor_deployment: name.map(str::to_owned),
            advisor_consultations_per_attempt: consultations,
            ..catalog_profile()
        };
        let advisor = |profile: &agent_controller_core::AgentProfile, role| advisor_for_run(&catalog, profile, role).map(|d| d.id);
        assert_eq!(advisor(&profile(Some("strong"), 1), ProfileRole::Coding).as_deref(), Some("strong"));
        assert_eq!(advisor(&profile(Some("strong"), 0), ProfileRole::Coding), None, "zero consultations disable the advisor");
        assert_eq!(advisor(&profile(None, 1), ProfileRole::Coding), None, "no named deployment, no advisor");
        assert_eq!(advisor(&profile(Some(""), 1), ProfileRole::Coding), None);
        assert_eq!(advisor(&profile(Some("not-in-catalog"), 1), ProfileRole::Coding), None, "not another model in its place");
        assert_eq!(advisor(&profile(Some("strong"), 1), ProfileRole::Explore), None, "only a coding run walks stages that consult");
        let not_ready = DispatchCatalog { deployments: vec![agent_controller_core::ModelDeployment { ready: false, ..strong }], ..Default::default() };
        assert!(advisor_for_run(&not_ready, &profile(Some("strong"), 1), ProfileRole::Coding).is_none(), "a deployment that is not ready advises nobody");
    }

    fn catalog_profile() -> agent_controller_core::AgentProfile {
        agent_controller_core::AgentProfile { unready_reason: None,
            id: "weak".into(), version: 1, ready: true, capabilities: vec![], allowed_tools: vec![], isolation: agent_controller_core::IsolationClass::Standard,
            image_digest: "x@sha256:y".into(), service_account: "sa".into(), cpu_limit: "1".into(), memory_limit: "1Gi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 1, max_model_rounds: 32, max_tool_calls: 256, budget_source: agent_controller_core::ProfileBudgetSource::Profile, process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        }
    }

    pub(super) fn test_job_spec() -> agent_controller_core::ManagedJobSpec {
        agent_controller_core::ManagedJobSpec {
            name: "managed-job".into(), operation_key: "managed:repo:task".into(), image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), runtime_class: None, cpu_limit: "100m".into(), memory_limit: "256Mi".into(), deadline_seconds: 60, idle_seconds: 900,
        }
    }

    pub(super) fn test_worker_config() -> ManagedWorkerConfig {
        ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(), repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: "master".into(), publish_base_ref: "master".into(), review_fix: None, review_fix_expected: false, model_url: "https://model.internal/v1".into(), model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(), model_secret_key: "api_key".into(), task_prompt: "Implement the task".into(),
            check_command: "cargo test".into(), allowed_commands: "cargo,git".into(), command_timeout_seconds: "300".into(), command_hard_cap_seconds: None,
            compile_check_command: String::new(),
            tls_insecure: "false".into(), model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180, max_model_rounds: 32, max_tool_calls: 256, worker_mode: "coding".into(), skills: None,
            stage_skillsets: None, review_instructions: String::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None, process: None, advisor: None, validation_image: None, evidence_test_command: None, deployment_trace: None, gateway_url: None, gateway_mode: None,
        }
    }

    /// agent-images-and-run-journal 1.5 (REQ-ARI-003), through the whole path a Job takes: the catalog the platform serves, the controller's
    /// dispatch, the Job spec and the manifest. A profile that names an image runs the reference the catalog holds NOW -- an edit of the image
    /// reaches the next Job, and a stale `image_digest` left in the profile body is not what runs; a profile written before images existed
    /// runs nothing (D17); a profile whose image has left the catalog does not run on a copy.
    #[test]
    fn a_job_runs_the_reference_of_the_image_its_profile_names_as_the_catalog_holds_it_now() {
        use metadata::{CatalogEntity, CatalogKind};
        let org = uuid::Uuid::new_v4();
        let entity = |kind, slug: &str, version, body: serde_json::Value| CatalogEntity {
            id: uuid::Uuid::new_v4(), org_id: org, kind, slug: slug.to_owned(), version, body,
            created_by: "t".into(), changed_by: "t".into(), changed_at: chrono::Utc::now(),
        };
        let reference = |digit: &str| format!("harbor.corp/agents/rust@sha256:{}", digit.repeat(64));
        let catalog_with = |image: Option<(i32, String)>| {
            let mut entities = vec![
                entity(CatalogKind::Provider, "ollama", 1, serde_json::json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
                entity(CatalogKind::Deployment, "qwen", 1, serde_json::json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})),
                entity(CatalogKind::Profile, "named", 1, serde_json::json!({"ready": true, "capabilities": ["explore", "named"], "isolation": "standard", "image": "rust", "image_digest": "stale@sha256:0000", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})),
                entity(CatalogKind::Profile, "legacy", 1, serde_json::json!({"ready": true, "capabilities": ["explore", "legacy"], "isolation": "standard", "image_digest": "legacy@sha256:1111", "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})),
                entity(CatalogKind::Runtime, "named-explore", 1, serde_json::json!({"profile_id": "named", "profile_version": 1, "role": "explore", "deployment": "qwen", "priority": 1, "max_concurrency": 1, "enabled": true})),
                entity(CatalogKind::Runtime, "legacy-explore", 1, serde_json::json!({"profile_id": "legacy", "profile_version": 1, "role": "explore", "deployment": "qwen", "priority": 1, "max_concurrency": 1, "enabled": true})),
            ];
            if let Some((version, reference)) = image {
                entities.push(entity(CatalogKind::Image, "rust", version, serde_json::json!({"display_name": "Rust", "registry": "corp", "reference": reference, "roles": ["explore"]})));
            }
            let ready = entities.iter().filter(|e| e.kind == CatalogKind::Deployment).map(|e| e.id).collect();
            metadata::agent_catalog::build_catalog(&entities, &std::collections::HashSet::new(), &std::collections::HashSet::new(), &ready, &std::collections::BTreeMap::new())
        };
        // What image a Job would start with, asking for the capability that selects the profile.
        let job_image = |catalog: &agent_controller_core::DispatchCatalog, capability: &str| -> Option<String> {
            let selection = catalog.dispatch(&agent_controller_core::DispatchRequest {
                // The catalog's runtimes carry the organization their entities belong to
                // (04b2eb8a5), so a request without it is rejected as not_assigned.
                repo_id: "r".into(), organization_id: Some(org.to_string()), role: agent_controller_core::ProfileRole::Explore,
                requirements: agent_controller_core::TaskRequirements { required_capabilities: vec![capability.into()], optional_capabilities: vec![], minimum_isolation: agent_controller_core::IsolationClass::Standard },
                in_flight: std::collections::BTreeMap::new(),
            }).ok()?;
            let spec = agent_controller_core::build_job_spec("managed:r:t", &selection.profile_selection()).ok()?;
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "secret", "r", "run", "task", "change", &test_worker_config())).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["image"].as_str().map(str::to_owned)
        };

        let first = catalog_with(Some((1, reference("a"))));
        assert_eq!(job_image(&first, "named"), Some(reference("a")), "the Job runs the image's reference, not the profile body's stale string");
        assert_eq!(job_image(&first, "legacy"), None, "a profile written before images existed (D17) runs nothing: no image of the catalog, no Job");

        // The image is edited -- a new digest, a new image version -- and the profile is not touched: the next Job gets the new reference.
        let edited = catalog_with(Some((2, reference("b"))));
        assert_eq!(job_image(&edited, "named"), Some(reference("b")), "an edit of the image reaches the Job");

        // The image left the catalog: the profile is not ready, so nothing runs on a stale copy; the old profile stays without an image.
        let gone = catalog_with(None);
        assert_eq!(job_image(&gone, "named"), None);
        assert_eq!(job_image(&gone, "legacy"), None);
    }

    /// agent-images-and-run-journal 1.6 (REQ-ARI-004) through the path a task takes: the catalog the platform serves (images with their
    /// stack tags, the organization's dictionary), over the wire to the controller, the task's tags turned into requirements, dispatch.
    /// A `rust` task goes to the rust image though a node image has the greater priority; a `kotlin` task with only a java image waits and
    /// the evaluation names the stack; a tag outside the dictionary limits nothing.
    #[test]
    fn a_task_goes_only_to_a_profile_whose_image_has_its_stack() {
        use metadata::{CatalogEntity, CatalogKind};
        use serde_json::json;
        let org = uuid::Uuid::new_v4();
        let entity = |kind, slug: &str, body: serde_json::Value| CatalogEntity {
            id: uuid::Uuid::new_v4(), org_id: org, kind, slug: slug.to_owned(), version: 1, body,
            created_by: "t".into(), changed_by: "t".into(), changed_at: chrono::Utc::now(),
        };
        let reference = |digit: &str| format!("harbor.corp/agents/x@sha256:{}", digit.repeat(64));
        let profile = |slug: &str, image: &str| entity(CatalogKind::Profile, slug, json!({"ready": true, "capabilities": ["coding"], "isolation": "standard", "image": image, "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60}));
        let runtime = |slug: &str, profile: &str, priority: i32| entity(CatalogKind::Runtime, slug, json!({"profile_id": profile, "profile_version": 1, "role": "coding", "deployment": "qwen", "priority": priority, "max_concurrency": 1, "enabled": true}));
        let mut entities = vec![
            entity(CatalogKind::Provider, "ollama", json!({"display_name": "o", "kind": "openai-compatible", "base_url": "http://x/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})),
            entity(CatalogKind::Deployment, "qwen", json!({"provider": "ollama", "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 4, "enabled": true})),
            entity(CatalogKind::Image, "node-img", json!({"display_name": "Node", "registry": "corp", "reference": reference("a"), "stack_tags": ["node"], "roles": ["coding"]})),
            entity(CatalogKind::Image, "rust-img", json!({"display_name": "Rust", "registry": "corp", "reference": reference("b"), "stack_tags": ["rust"], "roles": ["coding"]})),
            entity(CatalogKind::Image, "java-img", json!({"display_name": "Java", "registry": "corp", "reference": reference("c"), "stack_tags": ["java"], "roles": ["coding"]})),
            profile("node-worker", "node-img"), profile("rust-worker", "rust-img"), profile("java-worker", "java-img"),
            runtime("node-coding", "node-worker", 100), runtime("rust-coding", "rust-worker", 10), runtime("java-coding", "java-worker", 50),
        ];
        let deployment = entities.iter().find(|e| e.kind == CatalogKind::Deployment).map(|e| e.id).unwrap();
        let dictionaries = std::collections::BTreeMap::from([(org, ["rust", "node", "java", "kotlin"].map(String::from).to_vec())]);
        let built = |entities: &[CatalogEntity]| metadata::agent_catalog::build_catalog(entities, &std::collections::HashSet::new(), &std::collections::HashSet::from([deployment]), &std::collections::HashSet::from([deployment]), &dictionaries);
        // Over the wire, as the controller receives it.
        let catalog = agent_controller_core::DispatchCatalog::from_json(&serde_json::to_vec(&built(&entities)).unwrap()).unwrap();
        let org_id = org.to_string();
        let ask = |tags: &[&str]| {
            let tags: Vec<String> = tags.iter().map(|t| (*t).to_owned()).collect();
            let requirements = task_requirements_from_tags(&catalog, Some(&org_id), &tags);
            let request = agent_controller_core::DispatchRequest { repo_id: "r".into(), organization_id: Some(org_id.clone()), role: agent_controller_core::ProfileRole::Coding, requirements, in_flight: std::collections::BTreeMap::new() };
            (catalog.dispatch(&request).map(|selection| selection.profile.id), request)
        };

        assert_eq!(ask(&["rust"]).0.unwrap(), "rust-worker", "the stack is a requirement: not the profile with the greater priority");
        assert_eq!(ask(&["node"]).0.unwrap(), "node-worker");
        assert_eq!(ask(&["urgent-fix"]).0.unwrap(), "node-worker", "a tag outside the dictionary limits nothing: the first profile by priority");
        assert_eq!(ask(&[]).0.unwrap(), "node-worker");
        let (kotlin, request) = ask(&["kotlin"]);
        let Err(agent_controller_core::DispatchError::NoEligibleProfile { excluded }) = kotlin else { panic!("a kotlin task must wait, not go to the java profile") };
        assert!(excluded.iter().any(|reason| reason.starts_with("java-worker@1:missing_capability:stack:kotlin")), "{excluded:?}");
        let explanation = waiting_explanation(&catalog, &request, &excluded);
        assert_eq!(explanation["reason"], "no_profile_for_stack: kotlin", "the evaluation names the stack that is missing");
        assert_eq!(explanation["required_capabilities"], json!(["stack:kotlin"]));

        // An image of the stack is registered and given a profile: the next time the task is looked at, it goes there.
        entities.push(entity(CatalogKind::Image, "kotlin-img", json!({"display_name": "Kotlin", "registry": "corp", "reference": reference("d"), "stack_tags": ["kotlin"], "roles": ["coding"]})));
        entities.push(profile("kotlin-worker", "kotlin-img"));
        entities.push(runtime("kotlin-coding", "kotlin-worker", 1));
        let catalog = agent_controller_core::DispatchCatalog::from_json(&serde_json::to_vec(&built(&entities)).unwrap()).unwrap();
        let requirements = task_requirements_from_tags(&catalog, Some(&org_id), &["kotlin".to_owned()]);
        let request = agent_controller_core::DispatchRequest { repo_id: "r".into(), organization_id: Some(org_id.clone()), role: agent_controller_core::ProfileRole::Coding, requirements, in_flight: std::collections::BTreeMap::new() };
        assert_eq!(catalog.dispatch(&request).unwrap().profile.id, "kotlin-worker");
    }

    /// REQ-ACI-016: the Job carries the advisor under the advisor's own key. Its secret reference is not
    /// the executor's, so no one key stands for two models.
    #[test]
    fn the_job_gets_the_advisors_own_key_beside_the_executors() {
        let mut config = test_worker_config();
        config.advisor = Some(AdvisorSettings { deployment_catalog_entity_id: "advisor-deployment-id".into(), model_url: "https://strong.internal/v1".into(), model_id: "strong-model".into(), secret_name: "agent-managed-run-1".into(), secret_key: "api_key".into(), request_timeout_seconds: 180 });
        let spec = test_job_spec();
        let manifest = serde_json::to_value(job_manifest_for_run(&spec, "agent-managed-run-1", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
        let named = |name: &str| env.iter().find(|entry| entry["name"] == name).cloned();
        assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_URL").unwrap()["value"], "https://strong.internal/v1");
        assert_eq!(named("AGENT_WORKER_ADVISOR_DEPLOYMENT_ID").unwrap()["value"], "advisor-deployment-id");
        assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_ID").unwrap()["value"], "strong-model");
        let advisor_key = named("AGENT_WORKER_ADVISOR_API_KEY").unwrap()["valueFrom"]["secretKeyRef"].clone();
        let executor_key = named("AGENT_WORKER_MODEL_API_KEY").unwrap()["valueFrom"]["secretKeyRef"].clone();
        assert_eq!(advisor_key["key"], "api_key");
        assert_ne!(advisor_key, executor_key, "the advisor never reads the executor's key");
        assert!(!serde_json::to_string(&manifest).unwrap().contains("grant"), "no grant value in the manifest");

        let secret = managed_run_secret("agent-managed-run-1", "run-1", "GRANT");
        assert_eq!(secret["stringData"], serde_json::json!({"token": "GRANT"}), "the run Secret holds the grant only");

        // No advisor: the worker gets none of the variables, so it cannot half-have one.
        config.advisor = None;
        let manifest = serde_json::to_value(job_manifest_for_run(&spec, "agent-managed-run-1", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
        assert!(env.iter().all(|entry| !entry["name"].as_str().unwrap().starts_with("AGENT_WORKER_ADVISOR_")));
    }

    /// A model that thinks for minutes before its first token needs a longer silence limit than the worker's 180 s: the limit is the
    /// deployment's own setting, it reaches the Job of the executor and, separately, of the advisor, and the controller's environment
    /// does not decide it for every model.
    #[test]
    fn the_job_carries_the_silence_limit_of_the_deployment_of_each_model() {
        let env_of = |config: &ManagedWorkerConfig| {
            let manifest = serde_json::to_value(job_manifest_for_run(&test_job_spec(), "agent-managed-run-1", "repo-1", "run-1", "task-1", "change-1", config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        let value = |env: &[serde_json::Value], name: &str| env.iter().find(|entry| entry["name"] == name).map(|entry| entry["value"].clone());
        let mut slow = deployment_for_test("openai-chat-completions-v1");
        slow.request_timeout_seconds = Some(900);
        // The controller's own environment names another limit: it must not win over the deployment.
        let env_with_limit = |name: &str| if name == "APP_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS" { Some("30".to_owned()) } else { stale_env(name) };
        let mut config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &slow, &env_with_limit).unwrap();
        assert_eq!(config.model_request_timeout_seconds, 900);
        assert_eq!(value(&env_of(&config), "AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS"), Some(serde_json::json!("900")));
        // A deployment that sets none: the worker's default, spelled out in the Job.
        let unset = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("openai-chat-completions-v1"), &env_with_limit).unwrap();
        assert_eq!(value(&env_of(&unset), "AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS"), Some(serde_json::json!("180")));
        // The advisor has its own deployment and its own limit.
        let mut strong = test_deployment();
        strong.id = "strong".into();
        strong.request_timeout_seconds = Some(1200);
        config.advisor = Some(AdvisorSettings::for_deployment(&strong, "agent-managed-run-1", "api_key").unwrap());
        let env = env_of(&config);
        assert_eq!(value(&env, "AGENT_WORKER_ADVISOR_REQUEST_TIMEOUT_SECONDS"), Some(serde_json::json!("1200")));
        assert_eq!(value(&env, "AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS"), Some(serde_json::json!("900")), "the advisor's limit does not replace the executor's");
    }

    /// REQ-ACI-016: where the worker reads the advisor's key follows the advisor's own credential store.
    #[test]
    fn the_advisors_key_location_follows_its_own_store_and_is_never_the_executors_entry() {
        let mut advisor = test_deployment();
        advisor.id = "strong".into();
        let platform = AdvisorSettings::for_deployment(&advisor, "agent-managed-run-1", "api_key").unwrap();
        assert_eq!((platform.secret_name.as_str(), platform.secret_key.as_str()), ("agent-managed-run-1", "token"));
        advisor.credential_ref.store = "kubernetes".into();
        advisor.credential_ref.name = "strong-credentials".into();
        let kube = AdvisorSettings::for_deployment(&advisor, "agent-managed-run-1", "api_key").unwrap();
        assert_eq!((kube.secret_name.as_str(), kube.secret_key.as_str()), ("strong-credentials", "api_key"));
        advisor.credential_ref.store = "vault".into();
        assert!(AdvisorSettings::for_deployment(&advisor, "agent-managed-run-1", "api_key").unwrap_err().to_string().contains("unsupported credential store vault"));
    }

    /// The report of a replica that lost the race for a retry's run names the state it saw, so the platform can
    /// refuse it once the winner has moved the retry on; an ordinary update names none.
    #[tokio::test]
    async fn a_retry_report_can_name_the_state_it_was_made_from() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = bodies.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                kept.lock().unwrap().push(text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned());
                let body = r#"{"id":"r","intent_id":"i","repo_id":"p","task_id":"t","attempt":2,"parent_run_id":"a","child_run_id":"b","operation_key":"k","profile_id":"x","profile_version":1,"profile_attempt":1,"escalation_level":0,"root_profile_id":"x","root_profile_version":1,"state":"job_created","last_error":null}"#;
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();

        client.update_managed_retry_from("p", "r", "blocked", Some("HTTP 400"), Some("reserved")).await.unwrap();
        client.update_managed_retry("p", "r", "finished", None).await.unwrap();

        let sent: Vec<serde_json::Value> = bodies.lock().unwrap().iter().map(|b| serde_json::from_str(b).unwrap()).collect();
        assert_eq!(sent[0]["expected_state"], "reserved", "{}", sent[0]);
        assert!(sent[1]["expected_state"].is_null(), "an ordinary update is unconditional: {}", sent[1]);
    }

    /// run-time-limits 2.1 (REQ-RTL-003): a retry's Job gets the profile's deadline, not what is left of the chain's wall time. Live run
    /// 2026-11-13: retries were given 171-868 s of a 1800 s deadline and were killed in the middle of a model call.
    #[test]
    fn a_retry_job_keeps_the_deadline_of_its_profile_whatever_time_the_chain_has_spent() {
        let profile = agent_controller_core::AgentProfile { unready_reason: None,
            id: "weak".into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 1_800, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 0, max_model_rounds: 32, max_tool_calls: 256, budget_source: agent_controller_core::ProfileBudgetSource::Profile, process_ref: None, advisor_deployment: None, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400, provider_retry_delay_seconds: 900,
        };
        let retry = ManagedJobRetry {
            id: "retry-1".into(), intent_id: "i".into(), repo_id: "r".into(), task_id: "t".into(), attempt: 2,
            parent_run_id: "run-1".into(), child_run_id: "run-2".into(), operation_key: "o".into(),
            profile_id: "weak".into(), profile_version: 1, profile_attempt: 2, escalation_level: 0,
            root_profile_id: "weak".into(), root_profile_version: 1, state: "job_created".into(), last_error: None, active_time_remaining_seconds: Some(171), process: None,
        };
        let base = agent_controller_core::ProfileSelection { profile, excluded: Vec::new(), unmatched_optional_capabilities: Vec::new() };

        let built = retry_job_profile(base, &retry);

        assert_eq!(built.profile.deadline_seconds, 1_800);
    }

    /// run-time-limits 2.3 (REQ-RTL-001): the worker of a Job stops a command after the profile's `idle_seconds` without progress and lets a
    /// command that keeps making progress run until the Job's ceiling; the first run of 2026-11-13 had an hour's cap and a 300 s idle limit set
    /// for every profile alike.
    #[test]
    fn a_job_worker_gets_the_idle_limit_of_the_profile_and_no_wall_cap_below_the_ceiling() {
        let deployment = deployment_for_test("ollama-json-content-v1");
        let mut spec = test_job_spec();
        spec.idle_seconds = 1_200;
        spec.deadline_seconds = 14_400;
        let env_of = |hard_cap: Option<&'static str>, spec: &agent_controller_core::ManagedJobSpec| {
            let env = move |name: &str| if name == "APP_WORKER_COMMAND_HARD_CAP_SECONDS" { hard_cap.map(str::to_owned) } else { None };
            let mut config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment, &env).unwrap();
            apply_run_limits(&mut config, spec);
            (config.command_timeout_seconds, config.command_hard_cap_seconds)
        };

        assert_eq!(env_of(None, &spec), ("1200".to_owned(), Some("14400".to_owned())), "no cap of the deployment: the ceiling is the only wall");
        assert_eq!(env_of(Some("7200"), &spec), ("1200".to_owned(), Some("7200".to_owned())), "a cap the controller's deployment names stays as set");
        spec.idle_seconds = 300;
        assert_eq!(env_of(None, &spec).0, "300", "the idle limit is the field of the profile");
    }

    /// REQ-ACI-011: the profile's pause before a provider retry travels with the reservation, so the platform sets
    /// the retry's `not_before` from the profile the chain runs on.
    #[tokio::test]
    async fn the_reservation_of_a_retry_carries_the_profiles_provider_pause() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = bodies.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                kept.lock().unwrap().push(text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned());
                let body = r#"{"decision":"retry_reserved","retry":null,"blocked_task":null}"#;
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();

        client.reserve_managed_retry("r", "i", "run", 3, 0, None, 900, 172_800).await.unwrap();

        let sent: serde_json::Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(sent["provider_retry_delay_seconds"], 900, "{sent}");
        assert_eq!(sent["max_attempts"], 3);
        assert!(sent["max_active_time_seconds"].is_null(), "the chain has no wall-time budget (REQ-RTL-003): {sent}");
    }

    use agent_controller_core::{DispatchDecision, DispatchMode};

    #[test]
    fn default_environment_is_safe_for_server_deployments() {
        let config = RuntimeConfig {
            controller: ControllerConfig::default(),
            reconcile_interval: Duration::from_secs(30),
            profile_catalog: None,
        };
        assert!(!config.controller.enabled);
        assert_eq!(config.controller.mode, DispatchMode::External);
        assert_eq!(config.controller.decision(), DispatchDecision::Disabled);
    }

    /// Live stand 2026-09-25: 127 finished `agent-managed-*` Pods (96 Completed, 31 Error)
    /// and 7 recovery Pods, none ever removed, because no Job carried
    /// `ttlSecondsAfterFinished`. Kept three days by default so a failure can still be
    /// read; `0` keeps them (the old behaviour) for someone who wants it.
    #[test]
    fn a_finished_job_is_kept_three_days_unless_the_operator_says_otherwise() {
        let none = |_: &str| None;
        assert_eq!(job_ttl_from_env(&none), Some(259_200));
        let with = |value: &'static str| move |name: &str| (name == "APP_AGENT_CONTROLLER_JOB_TTL_SECS").then(|| value.to_owned());
        assert_eq!(job_ttl_from_env(&with("3600")), Some(3_600));
        assert_eq!(job_ttl_from_env(&with("0")), None, "0 keeps finished Jobs");
        assert_eq!(job_ttl_from_env(&with("soon")), Some(259_200), "a value that is not a number is not a way to keep everything");
    }

    #[test]
    fn a_task_tagged_propose_is_a_proposal_and_runs_in_its_own_worker_mode() {
        assert_eq!(dispatch_role(&["propose".into()]), agent_controller_core::ProfileRole::Propose);
        assert_eq!(dispatch_role(&["reviewer".into()]), agent_controller_core::ProfileRole::Reviewer);
        assert_eq!(dispatch_role(&["supervisor".into()]), agent_controller_core::ProfileRole::Supervisor);
        assert_eq!(dispatch_role(&[" Reviewer ".into(), "rust".into()]), agent_controller_core::ProfileRole::Reviewer, "the reviewer tag is case-insensitive");
        assert_eq!(dispatch_role(&[" Propose ".into(), "rust".into()]), agent_controller_core::ProfileRole::Propose);
        assert_eq!(dispatch_role(&["coding".into()]), agent_controller_core::ProfileRole::Coding, "every other task stays coding");
        assert_eq!(worker_mode_for(agent_controller_core::ProfileRole::Propose), "propose");
        assert_eq!(capacity_wait_for(agent_controller_core::ProfileRole::Propose, &|_| None), Duration::ZERO, "a proposal does not wait for a slot the way a question does");
    }

    #[test]
    fn job_manifest_contains_isolation_and_resource_guards() {
        let profile = agent_controller_core::AgentProfile { unready_reason: None,
            id: "smoke".into(),
            version: 1,
            ready: true,
            capabilities: Vec::new(),
            allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Kata,
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            cpu_limit: "1".into(),
            memory_limit: "512Mi".into(),
            deadline_seconds: 60,
            max_attempts: 3,
            escalation_depth: 1,
            advisor_consultations_per_attempt: 0,
            max_model_rounds: 32,
            max_tool_calls: 256,
            budget_source: agent_controller_core::ProfileBudgetSource::Profile,
            process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let selection = agent_controller_core::ProfileSelection {
            profile,
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        let spec = agent_controller_core::build_job_spec("managed:repo:task", &selection).unwrap();
        let manifest = serde_json::to_value(job_manifest(&spec)).unwrap();
        let pod = &manifest["spec"]["template"]["spec"];
        assert_eq!(pod["runtimeClassName"], "kata-qemu");
        assert_eq!(pod["automountServiceAccountToken"], false);
        assert_eq!(pod["securityContext"]["runAsNonRoot"], true);
        assert_eq!(manifest["spec"]["backoffLimit"], 0);
        assert_eq!(manifest["spec"]["ttlSecondsAfterFinished"], 259_200, "a finished Job must not stay in the cluster for ever");
        assert_eq!(pod["containers"][0]["resources"]["requests"]["cpu"], "1");
        assert_eq!(
            pod["containers"][0]["resources"]["limits"]["memory"],
            "512Mi"
        );
    }

    #[test]
    fn recovery_job_references_secret_without_embedding_token() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "recovery-job".into(),
            operation_key: "recovery:checkpoint".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: Some("kata-qemu".into()),
            cpu_limit: "1".into(),
            memory_limit: "512Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let manifest =
            serde_json::to_value(job_manifest_with_secret(&spec, "agent-recovery-run")).unwrap();
        let container = &manifest["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(container["env"][0]["name"], "PLATFORM_AGENT_TOKEN");
        assert_eq!(
            container["env"][0]["valueFrom"]["secretKeyRef"]["name"],
            "agent-recovery-run"
        );
        assert!(
            serde_json::to_string(&manifest)
                .unwrap()
                .find("one-time-secret")
                .is_none()
        );
    }

    #[test]
    fn managed_job_manifest_adds_run_identity_to_dynamic_object_metadata() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job".into(),
            operation_key: "managed:repo:task".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let worker_config = ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(),
            repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: "master".into(),
            publish_base_ref: "master".into(), review_fix: None, review_fix_expected: false,
            model_url: "https://model.internal/v1".into(),
            model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(),
            model_secret_key: "api_key".into(),
            task_prompt: "Implement the task".into(),
            check_command: "cargo test".into(),
            compile_check_command: "cargo check --workspace".into(),
            allowed_commands: "cargo,git".into(),
            command_timeout_seconds: "300".into(), command_hard_cap_seconds: None,
            tls_insecure: "false".into(),
            model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180, max_model_rounds: 32, max_tool_calls: 256,
            worker_mode: "coding".into(),
            skills: None,
            stage_skillsets: Some(serde_json::json!([{
                "entity_id": "skillset-1", "skillset": "stage-brief", "version": 2,
                "content_hash": "sha256", "content": {"notes": "pinned notes with $(LITERAL)"}
            }]).to_string()),
            review_instructions: "Check $(LITERAL).".into(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None,
            process: None, advisor: None,
            validation_image: None,
            evidence_test_command: None,
            deployment_trace: None, gateway_url: None, gateway_mode: None,
        };
        let manifest = serde_json::to_value(job_manifest_for_run(
            &spec,
            "agent-managed-run-1",
            "repo-1",
            "run-1",
            "task-1",
            "change-1",
            &worker_config,
        ))
        .unwrap();

        assert_eq!(
            manifest["metadata"]["labels"]["platform.example/managed-run"],
            "run-1"
        );
        assert_eq!(
            manifest["spec"]["template"]["metadata"]["labels"]["platform.example/managed-run"],
            "run-1"
        );
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array()
            .unwrap();
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_PLATFORM_URL"
                && entry["value"] == "https://platform.internal:8080"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_REPOSITORY_ID" && entry["value"] == "repo-1"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_AGENT_RUN_ID" && entry["value"] == "run-1"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_TASK_ID" && entry["value"] == "task-1"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_REPOSITORY_CHANGE_ID"
                && entry["value"] == "change-1"
        }));
        assert!(env.iter().any(|entry| entry["name"] == "AGENT_WORKER_STAGE_SKILLSETS" && entry["value"].as_str().unwrap().contains("pinned notes with $$(LITERAL)")));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_PLATFORM_TOKEN"
                && entry["valueFrom"]["secretKeyRef"]["name"] == "agent-managed-run-1"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_MODEL_API_KEY"
                && entry["valueFrom"]["secretKeyRef"]["name"] == "model-credentials"
                && entry["valueFrom"]["secretKeyRef"]["key"] == "api_key"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_TASK_PROMPT" && entry["value"] == "Implement the task"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_REVIEW_INSTRUCTIONS"
                && entry["value"] == "Check $$(LITERAL)."
        }));
        // REQ-MAR-015: the pinned compile check travels to the Job the same way the
        // check command does; the worker refuses the tool with the reason when it is empty.
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_COMPILE_CHECK_COMMAND" && entry["value"] == "cargo check --workspace"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_MODE" && entry["value"] == "coding"
        }));
        assert!(!env.iter().any(|entry| entry["name"] == "AGENT_WORKER_SKILLS"));
        assert_eq!(
            manifest["metadata"]["annotations"]["platform.example/skills-profile"],
            "none"
        );
        // Unset: the worker applies its own defaults (ACI28).
        assert!(!env.iter().any(|entry| entry["name"] == "AGENT_WORKER_VALIDATION_IMAGE" || entry["name"] == "AGENT_WORKER_EVIDENCE_TEST_COMMAND"));
    }

    #[test]
    fn managed_job_manifest_uses_the_selected_deployment_skill_profile() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-skills".into(),
            operation_key: "managed:repo:skills".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let worker_config = ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(),
            repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: "master".into(),
            publish_base_ref: "master".into(), review_fix: None, review_fix_expected: false,
            model_url: "https://model.internal/v1".into(),
            model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(),
            model_secret_key: "api_key".into(),
            task_prompt: "Explain the task".into(),
            check_command: "cargo test".into(),
            compile_check_command: String::new(),
            allowed_commands: "cargo,git".into(),
            command_timeout_seconds: "300".into(), command_hard_cap_seconds: None,
            tls_insecure: "false".into(),
            model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180, max_model_rounds: 32, max_tool_calls: 256,
            worker_mode: "explore".into(),
            skills: Some(r#"{"max_chars":4000,"form":"json-call","tools":["mcp__get_diff"]}"#.into()),
            stage_skillsets: None,
            review_instructions: String::new(),
            history_max_chars: None, masking: None, input_budget: None, command_output: None,
            process: None, advisor: None,
            validation_image: Some("registry.internal/validation:1".into()),
            evidence_test_command: Some("cargo test -p {package} {name} -- --exact".into()),
            deployment_trace: Some("qwen-explorer@1".into()), gateway_url: None, gateway_mode: None,
        };
        let manifest = serde_json::to_value(job_manifest_for_run(
            &spec,
            "agent-managed-run-skills",
            "repo-1",
            "run-skills",
            "task-skills",
            "change-skills",
            &worker_config,
        ))
        .unwrap();
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array()
            .unwrap();
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_SKILLS"
                && entry["value"] == r#"{"max_chars":4000,"form":"json-call","tools":["mcp__get_diff"]}"#
        }));
        // Set by the deployment: the worker gets both as given (ACI28).
        assert!(env.iter().any(|entry| entry["name"] == "AGENT_WORKER_VALIDATION_IMAGE" && entry["value"] == "registry.internal/validation:1"));
        assert!(env.iter().any(|entry| entry["name"] == "AGENT_WORKER_EVIDENCE_TEST_COMMAND" && entry["value"] == "cargo test -p {package} {name} -- --exact"));
        assert_eq!(
            manifest["metadata"]["annotations"]["platform.example/model-deployment"],
            "qwen-explorer@1"
        );
        assert_eq!(
            manifest["metadata"]["annotations"]["platform.example/skills-profile"],
            r#"{"max_chars":4000,"form":"json-call","tools":["mcp__get_diff"]}"#
        );
    }

    /// REQ-MSB-001: the notes of a deployment's skills profile reach the Job inside
    /// `AGENT_WORKER_SKILLS`, the variable the worker parses.
    #[test]
    fn a_job_gets_the_notes_of_its_deployments_skills_profile() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-notes".into(),
            operation_key: "managed:repo:notes".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        deployment.skills = Some(agent_controller_core::SkillProfile { max_chars: 4000, form: agent_controller_core::SkillForm::JsonCall, tools: None, notes: Some("For requirements use the requirement search.".into()), write_deadline_rounds: None, file_page_chars: None });
        let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment, &stale_env).unwrap();
        let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
        let skills = env.iter().find(|e| e["name"] == "AGENT_WORKER_SKILLS").expect("the skills profile must reach the Job")["value"].as_str().unwrap().to_owned();
        let parsed: serde_json::Value = serde_json::from_str(&skills).unwrap();
        assert_eq!(parsed["notes"], "For requirements use the requirement search.", "{skills}");
    }

    #[test]
    fn a_job_gets_the_history_budget_of_its_deployment_and_none_without_one() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-history".into(),
            operation_key: "managed:repo:history".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let env_names = |deployment: &agent_controller_core::ModelDeployment| {
            let mut config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), deployment, &stale_env).unwrap();
            config.max_model_rounds = 2;
            config.max_tool_calls = 3;
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        assert!(!env_names(&deployment).iter().any(|e| e["name"] == "AGENT_WORKER_HISTORY_MAX_CHARS"), "no profile, no variable");
        deployment.history = Some(agent_controller_core::HistoryProfile { max_chars: 6000 });
        let env = env_names(&deployment);
        let entry = env.iter().find(|e| e["name"] == "AGENT_WORKER_HISTORY_MAX_CHARS").expect("the budget must reach the Job");
        assert_eq!(entry["value"], "6000");
        assert_eq!(env.iter().find(|e| e["name"] == "AGENT_WORKER_MAX_MODEL_ROUNDS").unwrap()["value"], "2");
        assert_eq!(env.iter().find(|e| e["name"] == "AGENT_WORKER_MAX_TOOL_CALLS").unwrap()["value"], "3");
    }

    /// REQ-HTE-001 (task 1.2): the masking window on the deployment card reaches the Job as the value the worker parses,
    /// and a deployment without one sends no variable, so the worker's default window applies.
    #[test]
    fn a_job_gets_the_masking_window_of_its_deployment_and_none_without_one() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-masking".into(),
            operation_key: "managed:repo:masking".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let env = |deployment: &agent_controller_core::ModelDeployment| {
            let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), deployment, &stale_env).unwrap();
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        assert!(!env(&deployment).iter().any(|e| e["name"] == "AGENT_WORKER_MASKING"), "no profile, no variable");
        deployment.masking = Some(agent_controller_core::MaskingProfile { window_rounds: 2, min_chars: 700 });
        let env = env(&deployment);
        let value = env.iter().find(|e| e["name"] == "AGENT_WORKER_MASKING").expect("the window must reach the Job")["value"].as_str().unwrap().to_owned();
        let parsed: agent_controller_core::MaskingProfile = serde_json::from_str(&value).unwrap();
        assert_eq!(parsed, agent_controller_core::MaskingProfile { window_rounds: 2, min_chars: 700 });
        assert!(!env.iter().any(|e| e["name"] == "AGENT_WORKER_HISTORY_MAX_CHARS"), "the masking window is not the history budget");
    }

    /// REQ-MAR-006 (task 6.8): the input marks on the deployment card reach the Job as the value the worker parses, and a deployment
    /// without them sends no variable, so the worker's default marks apply.
    #[test]
    fn a_job_gets_the_input_budget_of_its_deployment_and_none_without_one() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-input-budget".into(),
            operation_key: "managed:repo:input-budget".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let env = |deployment: &agent_controller_core::ModelDeployment| {
            let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), deployment, &stale_env).unwrap();
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        assert!(!env(&deployment).iter().any(|e| e["name"] == "AGENT_WORKER_INPUT_BUDGET"), "no marks, no variable");
        deployment.input_budget = Some(agent_controller_core::InputBudgetProfile { high_chars: 200_000, low_chars: 150_000 });
        let env = env(&deployment);
        let value = env.iter().find(|e| e["name"] == "AGENT_WORKER_INPUT_BUDGET").expect("the marks must reach the Job")["value"].as_str().unwrap().to_owned();
        let parsed: agent_controller_core::InputBudgetProfile = serde_json::from_str(&value).unwrap();
        assert_eq!(parsed, agent_controller_core::InputBudgetProfile { high_chars: 200_000, low_chars: 150_000 });
        assert!(!env.iter().any(|e| e["name"] == "AGENT_WORKER_MASKING"), "the marks are not the masking window");
    }

    /// REQ-HTE-005 (task 4.5): the command output limit on the deployment card reaches the Job as `AGENT_WORKER_COMMAND_OUTPUT`, and a deployment
    /// without one sends no variable, so the worker's default limit applies.
    #[test]
    fn a_job_gets_the_command_output_limit_of_its_deployment_and_none_without_one() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-command-output".into(),
            operation_key: "managed:repo:command-output".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "256Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let env = |deployment: &agent_controller_core::ModelDeployment| {
            let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), deployment, &stale_env).unwrap();
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        assert!(!env(&deployment).iter().any(|e| e["name"] == "AGENT_WORKER_COMMAND_OUTPUT"), "no limit, no variable");
        deployment.command_output = Some(agent_controller_core::CommandOutputProfile { max_bytes: 20_000 });
        let env = env(&deployment);
        let value = env.iter().find(|e| e["name"] == "AGENT_WORKER_COMMAND_OUTPUT").expect("the limit must reach the Job")["value"].as_str().unwrap().to_owned();
        let parsed: agent_controller_core::CommandOutputProfile = serde_json::from_str(&value).unwrap();
        assert_eq!(parsed, agent_controller_core::CommandOutputProfile { max_bytes: 20_000 });
        assert!(!env.iter().any(|e| e["name"] == "AGENT_WORKER_INPUT_BUDGET"), "the limit is not the input marks");
    }

    /// REQ-ACI-018: the Job carries the process its profile names -- the catalog's document, not the
    /// worker's built-in one -- and the built-in default for a profile that names none; a role that walks
    /// no process gets no variable. The worker reads exactly what the controller resolved.
    #[test]
    fn a_coding_job_gets_the_process_its_profile_names() {
        use agent_controller_core::{ProcessDefinition, ProcessStage, ProcessStageKind::{Model, Platform}, ProfileRole};
        let stage = |name: &str, kind| ProcessStage { name: name.into(), kind, skills: Vec::new(), tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None };
        let weak_cycle = ProcessDefinition { id: "weak-model-cycle".into(), version: 3, stages: vec![stage("locate", Platform), stage("second-look", Model), stage("edit", Model)] };
        let profile = |process_ref: Option<&str>| agent_controller_core::AgentProfile { unready_reason: None,
            id: "coding".into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 0, max_model_rounds: 32, max_tool_calls: 256, budget_source: agent_controller_core::ProfileBudgetSource::Profile, process_ref: process_ref.map(str::to_owned), advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        let catalog = agent_controller_core::DispatchCatalog { processes: vec![weak_cycle.clone()], ..Default::default() };
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-process".into(), operation_key: "managed:repo:process".into(), image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), runtime_class: None, cpu_limit: "100m".into(), memory_limit: "256Mi".into(), deadline_seconds: 60, idle_seconds: 900,
        };
        let variable = |process: Option<String>| {
            let mut config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), &deployment_for_test("ollama-json-content-v1"), &stale_env).unwrap();
            config.process = process;
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().iter().find(|e| e["name"] == "AGENT_WORKER_PROCESS").map(|e| e["value"].as_str().unwrap().to_owned())
        };

        let named = variable(process_for_run(&catalog, &profile(Some("weak-model-cycle")), ProfileRole::Coding, None).unwrap()).expect("the named process must reach the Job");
        assert_eq!(serde_json::from_str::<ProcessDefinition>(&named).unwrap(), weak_cycle);
        let default = variable(process_for_run(&catalog, &profile(None), ProfileRole::Coding, None).unwrap()).expect("a profile naming none still gets the process it walks");
        assert_eq!(serde_json::from_str::<ProcessDefinition>(&default).unwrap(), ProcessDefinition::built_in_default());
        assert_eq!(variable(process_for_run(&catalog, &profile(Some("weak-model-cycle")), ProfileRole::Explore, None).unwrap()), None, "an explore run walks no process");
    }

    /// REQ-ACI-020: a chain walks the process it was pinned to when its first attempt was reserved. A
    /// newer version published to the catalog since changes nothing for it; a pinned document that cannot
    /// be read is an error, never a quiet fall back to the catalog's current one.
    #[test]
    fn a_pinned_chain_keeps_its_process_when_the_catalog_moves() {
        use agent_controller_core::{ProcessDefinition, ProcessStage, ProcessStageKind::{Model, Platform}, ProfileRole};
        let stage = |name: &str, kind| ProcessStage { name: name.into(), kind, skills: Vec::new(), tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None };
        let version = |version, stages| ProcessDefinition { id: "weak-model-cycle".into(), version, stages };
        let first = version(1, vec![stage("locate", Platform), stage("edit", Model)]);
        let second = version(2, vec![stage("locate", Platform), stage("second-look", Model), stage("edit", Model)]);
        let profile = agent_controller_core::AgentProfile { unready_reason: None,
            id: "coding".into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 0, max_model_rounds: 32, max_tool_calls: 256, budget_source: agent_controller_core::ProfileBudgetSource::Profile, process_ref: Some("weak-model-cycle".into()), advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
        };
        // The chain began under version 1; the catalog now serves version 2.
        let catalog = agent_controller_core::DispatchCatalog { processes: vec![second.clone()], ..Default::default() };
        let pinned = serde_json::to_value(&first).unwrap();

        let of = |text: Option<String>| serde_json::from_str::<ProcessDefinition>(&text.unwrap()).unwrap();
        assert_eq!(of(process_for_run(&catalog, &profile, ProfileRole::Coding, Some(&pinned)).unwrap()), first, "a later attempt walks the pinned version");
        assert_eq!(of(process_for_run(&catalog, &profile, ProfileRole::Coding, None).unwrap()), second, "a chain not yet pinned takes the catalog's current version");
        assert!(process_for_run(&catalog, &profile, ProfileRole::Coding, Some(&serde_json::json!({"id": "x"}))).is_err(), "an unreadable pin is refused, not replaced");
    }

    #[test]
    fn kubernetes_already_exists_is_a_convergent_replica_race() {
        let error = kube::Error::Api(kube::error::ErrorResponse {
            status: "Failure".into(),
            message: "jobs.batch already exists".into(),
            reason: "AlreadyExists".into(),
            code: 409,
        });
        assert!(is_already_exists(&anyhow::Error::new(error)));

        let other = kube::Error::Api(kube::error::ErrorResponse {
            status: "Failure".into(),
            message: "forbidden".into(),
            reason: "Forbidden".into(),
            code: 403,
        });
        assert!(!is_already_exists(&anyhow::Error::new(other)));
    }

    #[test]
    fn an_uncertain_job_submit_keeps_the_run_secret_for_operation_lookup() {
        let api_error = |code| kube::Error::Api(kube::error::ErrorResponse {
            status: "Failure".into(),
            message: "Job submission outcome is uncertain".into(),
            reason: "Failure".into(),
            code,
        });

        assert!(!job_create_error_is_definite_rejection(&api_error(500)));
        assert!(!job_create_error_is_definite_rejection(&api_error(408)));
        assert!(!job_create_error_is_definite_rejection(&api_error(409)));
        assert!(!job_create_error_is_definite_rejection(&api_error(429)));
        assert!(job_create_error_is_definite_rejection(&api_error(403)));
    }

    #[test]
    fn recovery_job_carries_reconciliation_identity_but_not_the_token() {
        let spec = agent_controller_core::ManagedJobSpec {
            name: "recovery-job".into(),
            operation_key: "recovery:checkpoint".into(),
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            runtime_class: None,
            cpu_limit: "1".into(),
            memory_limit: "512Mi".into(),
            deadline_seconds: 60, idle_seconds: 900,
        };
        let recovery: ResumedAgentRun = serde_json::from_value(serde_json::json!({
            "repo_id": "repo-1",
            "run_id": "run-1",
            "parent_run_id": "old-run",
            "task_id": "task",
            "repository_change_id": "change-1",
            "task_prompt": "Continue the task",
            "checkpoint_id": "checkpoint-1",
            "fencing_epoch": 2,
            "grant_token": "secret-value",
            "workspace": {"branch": "agent/continuation/run-1", "ref": "refs/heads/agent/continuation/run-1", "base_sha": "a", "commit_sha": "b"}
        })).unwrap();
        let manifest = serde_json::to_value(job_manifest_with_recovery(
            &spec,
            "secret-run-1",
            &recovery,
            &recovery_worker_config(&recovery),
        ))
        .unwrap();
        let labels = &manifest["metadata"]["labels"];
        assert_eq!(labels["platform.example/recovery-run"], "run-1");
        assert_eq!(labels["platform.example/recovery-repo"], "repo-1");
        assert_eq!(labels["platform.example/checkpoint"], "checkpoint-1");
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"]
            .as_array()
            .unwrap();
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_PLATFORM_URL"
                && entry["value"] == "https://platform.internal:8080"
        }));
        assert!(env.iter().any(|entry| {
            entry["name"] == "AGENT_WORKER_REPOSITORY_ID" && entry["value"] == "repo-1"
        }));
        assert!(
            serde_json::to_string(&manifest)
                .unwrap()
                .find("secret-value")
                .is_none()
        );
    }

    #[test]
    fn recovery_secret_selector_is_stable_and_label_safe() {
        assert_eq!(label_value("run:with/slashes"), "run-with-slashes");
        assert_eq!(label_value("run-123"), "run-123");
    }

    #[test]
    fn recovery_manifest_bounds_live_operation_identity_for_kubernetes() {
        let operation_key = "recovery:b55623ed-10b1-414b-8985-3f8da06df039:813d04e5-f924-40df-9691-f1150e3594f7";
        let selection = agent_controller_core::ProfileSelection {
            profile: agent_controller_core::AgentProfile { unready_reason: None,
                id: "continuity-live".into(),
                version: 1,
                ready: true,
                capabilities: Vec::new(),
                allowed_tools: Vec::new(),
                isolation: agent_controller_core::IsolationClass::Standard,
                image_digest: "registry.example/agent@sha256:abc".into(),
                service_account: "agent-runner".into(),
                cpu_limit: "100m".into(),
                memory_limit: "256Mi".into(),
                deadline_seconds: 60,
                max_attempts: 3,
                escalation_depth: 1,
                advisor_consultations_per_attempt: 0,
                max_model_rounds: 32,
                max_tool_calls: 256,
                budget_source: agent_controller_core::ProfileBudgetSource::Profile,
                process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
            },
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        let spec = agent_controller_core::build_job_spec(operation_key, &selection).unwrap();
        let recovery: ResumedAgentRun = serde_json::from_value(serde_json::json!({
            "repo_id": "b55623ed-10b1-414b-8985-3f8da06df039",
            "run_id": "f86e33d3-3f36-41cd-8d63-e0dcda49a7e4",
            "parent_run_id": "3f388cdc-e646-4379-9406-57f911ce829f",
            "task_id": "53c382d6-a049-434d-9257-678a68a31e68",
            "repository_change_id": "change-1",
            "task_prompt": "Continue the task",
            "checkpoint_id": "813d04e5-f924-40df-9691-f1150e3594f7",
            "fencing_epoch": 2,
            "grant_token": "secret-value",
            "workspace": {"branch": "agent/continuation/live", "ref": "refs/heads/agent/continuation/live", "base_sha": "a", "commit_sha": "b"}
        }))
        .unwrap();

        let manifest = serde_json::to_value(job_manifest_with_recovery(
            &spec,
            "agent-recovery-f86e33d3-3f36-41cd-8d63-e0dcda49a7e4",
            &recovery,
            &recovery_worker_config(&recovery),
        ))
        .unwrap();

        assert!(manifest["metadata"]["name"].as_str().unwrap().len() <= 63);
        assert!(
            manifest["metadata"]["labels"]["platform.example/operation-key"]
                .as_str()
                .unwrap()
                .len()
                <= 63
        );
        assert_eq!(
            manifest["metadata"]["annotations"]["platform.example/operation-key"],
            operation_key
        );
    }

    #[test]
    fn recovery_job_requires_worker_outcome_before_success() {
        assert_eq!(
            recovery_job_action("created", agent_controller_core::JobPhase::Running),
            RecoveryJobAction::Transition {
                status: "running",
                summary: "managed recovery Job is running",
                outcome: "job_running",
            }
        );
        assert_eq!(
            recovery_job_action("running", agent_controller_core::JobPhase::Succeeded),
            RecoveryJobAction::Transition {
                status: "failed",
                summary:
                    "managed recovery Job exited without reporting a terminal Agent Run outcome",
                outcome: "worker_outcome_missing",
            }
        );
        assert_eq!(
            recovery_job_action("completed", agent_controller_core::JobPhase::Succeeded),
            RecoveryJobAction::DeleteSecret
        );
        assert_eq!(
            recovery_job_action("running", agent_controller_core::JobPhase::Failed),
            RecoveryJobAction::Transition {
                status: "failed",
                summary: "managed recovery Job failed",
                outcome: "job_failed",
            }
        );
    }

    #[test]
    fn waiting_recovery_job_is_released_without_promoting_waiting_to_terminal() {
        assert_eq!(
            recovery_job_action("waiting_external", agent_controller_core::JobPhase::Running),
            RecoveryJobAction::DeleteJob
        );
        assert_eq!(
            recovery_job_action("waiting_human", agent_controller_core::JobPhase::Succeeded),
            RecoveryJobAction::DeleteJob
        );
        assert_eq!(
            recovery_job_action("waiting_feedback", agent_controller_core::JobPhase::Unknown),
            RecoveryJobAction::None
        );
    }

    #[test]
    fn persisted_intent_keeps_the_profile_identity_across_reconciliation() {
        let catalog = agent_controller_core::DispatchCatalog {
            stack_dictionaries: Default::default(),
            profiles: vec![agent_controller_core::AgentProfile { unready_reason: None,
                id: "rust".into(),
                version: 3,
                ready: true,
                capabilities: Vec::new(),
                allowed_tools: Vec::new(),
                isolation: agent_controller_core::IsolationClass::Standard,
                image_digest: "registry.example/agent@sha256:abc".into(),
                service_account: "agent-runner".into(),
                cpu_limit: "100m".into(),
                memory_limit: "256Mi".into(),
                deadline_seconds: 60,
                max_attempts: 3,
                escalation_depth: 1,
                advisor_consultations_per_attempt: 0,
                max_model_rounds: 32,
                max_tool_calls: 256,
                budget_source: agent_controller_core::ProfileBudgetSource::Profile,
                process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800, idle_seconds: 900, hard_ceiling_seconds: 14_400,
            }],
            processes: Vec::new(),
            deployments: vec![agent_controller_core::ModelDeployment {
                id: "model".into(),
                version: 1,
                provider: "openai-compatible".into(),
                model_id: "model".into(),
                base_url: "https://model.internal/v1".into(),
                compatibility_profile: "openai-chat-completions-v1".into(),
                credential_ref: agent_controller_core::SecretRef {
                    store: "kubernetes".into(),
                    name: "model-credentials".into(),
                    version: Some(1),
                },
                capabilities: vec!["streaming".into(), "tool_calling".into()],
                ready: true,
                max_concurrency: 1,
                skills: None,
                history: None, masking: None, input_budget: None, command_output: None, unready_reason: None,
             request_timeout_seconds: None, }],
            runtimes: vec![agent_controller_core::ProfileRuntime {
                profile_id: "rust".into(),
                profile_version: 3,
                organization_id: None,
                role: agent_controller_core::ProfileRole::Coding,
                deployment_id: "model".into(),
                deployment_version: 1,
                priority: 1,
                max_concurrency: 1,
                allowed_networks: vec!["model-endpoint".into()],
            }],
            assignments: Vec::new(),
        };
        let intent = ManagedJobIntent {
            id: "intent-1".into(),
            repo_id: "repo-1".into(),
            task_id: "task-1".into(),
            dedup_key: "managed:repo-1:task-1".into(),
            operation_key: "managed:repo-1:task-1:attempt-2".into(),
            profile_id: "rust".into(),
            profile_version: 3,
            attempt: 2,
            run_id: Some("run-1".into()),
            state: "run_created".into(),
            last_error: Some("pod restarted".into()),
            selection_explanation: None,
            lease_owner: None, process: None,
            next_reconcile_at: None, retry_at: None,
        };
        let selection = persisted_profile_selection(&catalog, &intent, Some(&("model".into(), 1))).unwrap();
        assert_eq!(selection.profile.id, "rust");
        assert_eq!(selection.profile.version, 3);
        assert_eq!(selection.deployment.model_id, "model");
        assert_eq!(selection.deployment.credential_ref.name, "model-credentials");

        // REQ-ECI-004: a runtime that now points elsewhere is a mismatch, not
        // a new deployment for an already started chain.
        let mismatch = persisted_profile_selection(&catalog, &intent, Some(&("other".into(), 2))).unwrap_err().to_string();
        assert!(mismatch.contains("pinned to deployment other@2"), "{mismatch}");
        assert!(mismatch.contains("model@1"), "{mismatch}");
    }

    /// REQ-ECI-004 / ECI-R4: only a recorded deployment pair is reused for a
    /// started chain; a missing or partial explanation is not guessed.
    #[test]
    fn deployment_from_explanation_reads_only_a_recorded_pair() {
        let recorded = serde_json::json!({"selected": {"deployment_id": "model", "deployment_version": 2}});
        assert_eq!(deployment_from_explanation(Some(&recorded)), Some(("model".into(), 2)));
        assert_eq!(deployment_from_explanation(None), None);
        assert_eq!(deployment_from_explanation(Some(&serde_json::json!({"selected": {}}))), None);
        assert_eq!(deployment_from_explanation(Some(&serde_json::json!({"selected": {"deployment_id": "model"}}))), None);
    }

    #[test]
    fn metrics_snapshot_reports_state_and_counters() {
        let metrics = ControllerMetrics::default();
        metrics.set_state(ControllerState::Waiting);
        metrics.event();
        metrics.blocked();
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.state, ControllerState::Waiting);
        assert_eq!(snapshot.events, 1);
        assert_eq!(snapshot.blocked, 1);
    }

    #[test]
    fn prometheus_metrics_report_readiness_and_one_active_state() {
        let metrics = ControllerMetrics::default();
        metrics.set_ready(true);
        metrics.set_state(ControllerState::Waiting);
        metrics.event();

        let rendered = prometheus_metrics(&metrics);
        assert!(rendered.contains("agent_controller_ready 1"));
        assert!(rendered.contains("agent_controller_state{state=\"waiting\"} 1"));
        assert!(rendered.contains("agent_controller_state{state=\"idle\"} 0"));
        assert!(rendered.contains("agent_controller_events_total 1"));
    }

    #[test]
    fn cold_resume_response_keeps_new_fence_and_workspace_identity() {
        let response: ResumedAgentRun = serde_json::from_value(serde_json::json!({
            "run_id": "new-run",
            "parent_run_id": "old-run",
            "task_id": "task",
            "repository_change_id": "change",
            "task_prompt": "Continue the task",
            "checkpoint_id": "checkpoint",
            "fencing_epoch": 7,
            "grant_token": "one-time-secret",
            "workspace": {
                "branch": "agent/continuation/new-run",
                "ref": "refs/heads/agent/continuation/new-run",
                "base_sha": "a".repeat(40),
                "commit_sha": "b".repeat(40)
            }
        }))
        .unwrap();
        assert_eq!(response.fencing_epoch, 7);
        assert_eq!(
            response.workspace.ref_name,
            "refs/heads/agent/continuation/new-run"
        );
        assert_eq!(response.workspace.commit_sha.len(), 40);
    }

    #[test]
    fn recovery_event_contains_only_platform_lookup_identity() {
        let event = agent_controller_core::CheckpointRecoveryEvent::from_json(
            br#"{"repo_id":"repo","run_id":"run","checkpoint_id":"checkpoint"}"#,
        )
        .unwrap();
        assert_eq!(event.repo_id, "repo");
        assert!(agent_controller_core::CheckpointRecoveryEvent::from_json(
            br#"{"repo_id":"repo","run_id":"run","checkpoint_id":"checkpoint","grant_token":"secret"}"#,
        )
        .is_err());
    }

    fn recovery_catalog() -> agent_controller_core::DispatchCatalog {
        let profile = |id: &str, version: u32, ready: bool, image: &str| serde_json::json!({
            "id": id, "version": version, "ready": ready, "unready_reason": if ready { serde_json::Value::Null } else { "image_missing".into() },
            "capabilities": [], "isolation": "standard", "image_digest": image, "service_account": "s", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60,
        });
        let runtime = |id: &str, version: u32| serde_json::json!({"profile_id": id, "profile_version": version, "role": "coding", "deployment_id": "d", "deployment_version": 1, "priority": 1, "max_concurrency": 4});
        serde_json::from_value(serde_json::json!({
            // "aaa" sorts first and "coder" 4 is the current version: both are the wrong answer for a run that pinned coder 3.
            "profiles": [profile("aaa", 1, true, "img-aaa"), profile("coder", 3, true, "img-coder-3"), profile("coder", 4, true, "img-coder-4"), profile("gone-ready", 1, false, "img-unready")],
            "deployments": [{"id": "d", "version": 1, "provider": "openai-compatible", "model_id": "m", "base_url": "http://x/v1", "compatibility_profile": "ollama-json-content-v1", "credential_ref": {"store": "kubernetes", "name": "k"}, "ready": true, "max_concurrency": 4}],
            "runtimes": [runtime("aaa", 1), runtime("coder", 3), runtime("coder", 4), runtime("gone-ready", 1)],
        })).unwrap()
    }

    fn resumed(profile: Option<(&str, u32)>) -> ResumedAgentRun {
        serde_json::from_value(serde_json::json!({
            "repo_id": "r1", "run_id": "run-1", "parent_run_id": "old-run", "task_id": "task", "repository_change_id": "change-1",
            "task_prompt": "Continue the task", "checkpoint_id": "checkpoint-1", "fencing_epoch": 2, "grant_token": "secret-value",
            "profile_id": profile.map(|p| p.0), "profile_version": profile.map(|p| p.1),
            "workspace": {"branch": "agent/continuation/run-1", "ref": "refs/heads/agent/continuation/run-1", "base_sha": "a", "commit_sha": "b"}
        })).unwrap()
    }

    /// registry-auth-followups 4.2 (FU-D4, REQ-ARI-008): the recovery Job runs the profile the interrupted run PINNED -- its version, not the
    /// current one, and not the first ready profile of the catalog. A profile that is not ready, or not in the catalog, blocks the recovery
    /// with the reason; a run with no profile takes any ready one, as before.
    #[test]
    fn a_recovery_runs_the_profile_its_run_pinned_or_is_blocked_with_the_reason() {
        let catalog = recovery_catalog();
        let image = |recovery: &ResumedAgentRun| recovery_selection(&catalog, recovery).map(|selection| selection.profile.image_digest);
        assert_eq!(image(&resumed(Some(("coder", 3)))), Ok("img-coder-3".to_owned()), "the pinned version, not the current 4 and not the first ready profile");
        assert_eq!(image(&resumed(Some(("coder", 4)))), Ok("img-coder-4".to_owned()));
        assert_eq!(image(&resumed(None)), Ok("img-aaa".to_owned()), "a run without a profile works as before");
        let unready = image(&resumed(Some(("gone-ready", 1)))).unwrap_err();
        assert!(unready.contains("gone-ready@1") && unready.contains("image_missing"), "the reason the catalog gives: {unready}");
        let absent = image(&resumed(Some(("coder", 2)))).unwrap_err();
        assert!(absent.contains("coder@2") && absent.contains("not in the catalog"), "{absent}");
        let mut half = resumed(Some(("coder", 3)));
        half.profile_version = None;
        assert!(image(&half).unwrap_err().contains("without its version"), "a profile with no version is never resolved to the current one");
    }

    /// A repository-scoped assignment only matches when recovery dispatch
    /// carries the run's repository and organization. Dropping them rejected
    /// the pinned profile with `not_assigned`, so the continuation never got a
    /// Job even though the resume itself succeeded.
    #[test]
    fn a_recovery_dispatches_with_the_repository_and_organization_of_its_run() {
        let mut catalog = recovery_catalog();
        for runtime in &mut catalog.runtimes {
            runtime.organization_id = Some("org-1".into());
        }
        catalog.assignments = vec![agent_controller_core::ProfileAssignment {
            profile_id: "coder".into(),
            profile_version: 3,
            scope: agent_controller_core::ProfileAssignmentScope::Repository { repo_id: "r1".into() },
            effect: agent_controller_core::ProfileAssignmentEffect::Allow,
        }];
        let mut run = resumed(Some(("coder", 3)));
        run.organization_id = Some("org-1".into());
        assert_eq!(recovery_selection(&catalog, &run).map(|selection| selection.profile.image_digest), Ok("img-coder-3".to_owned()));
        run.organization_id = Some("org-2".into());
        assert!(recovery_selection(&catalog, &run).unwrap_err().contains("not_assigned"), "another organization must not inherit the assignment");
    }

    /// A Kubernetes API stand-in: Secrets and Jobs of one namespace, kept in memory, every request recorded as (method, path, body).
    /// A Job is refused with 422 when `reject_jobs` is set.
    struct FakeCluster {
        requests: std::sync::Mutex<Vec<(String, String, serde_json::Value)>>,
        secrets: std::sync::Mutex<std::collections::BTreeMap<String, serde_json::Value>>,
        jobs: std::sync::Mutex<std::collections::BTreeMap<String, serde_json::Value>>,
        retain_jobs: bool,
        reject_jobs: bool,
    }

    async fn fake_cluster(reject_jobs: bool) -> (KubernetesJobClient, std::sync::Arc<FakeCluster>) {
        fake_cluster_with_job_retention(reject_jobs, false).await
    }

    async fn fake_cluster_with_job_retention(reject_jobs: bool, retain_jobs: bool) -> (KubernetesJobClient, std::sync::Arc<FakeCluster>) {
        use axum::{body::Bytes, http::{Method, Uri}};
        let cluster = std::sync::Arc::new(FakeCluster { requests: Default::default(), secrets: Default::default(), jobs: Default::default(), retain_jobs, reject_jobs });
        async fn handle(State(cluster): State<std::sync::Arc<FakeCluster>>, method: Method, uri: Uri, body: Bytes) -> (StatusCode, axum::Json<serde_json::Value>) {
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
            let path = uri.path().to_owned();
            cluster.requests.lock().unwrap().push((method.to_string(), path.clone(), body.clone()));
            let status = |code: u16, reason: &str| (StatusCode::from_u16(code).unwrap(), axum::Json(serde_json::json!({"kind": "Status", "apiVersion": "v1", "status": "Failure", "message": reason, "reason": reason, "code": code})));
            let ok = |value: serde_json::Value| (StatusCode::OK, axum::Json(value));
            if path.ends_with("/secrets") && method == Method::POST {
                let name = body["metadata"]["name"].as_str().unwrap_or_default().to_owned();
                cluster.secrets.lock().unwrap().insert(name, body.clone());
                return (StatusCode::CREATED, axum::Json(body));
            }
            if path.ends_with("/secrets") && method == Method::GET {
                let selector = uri.query().unwrap_or_default().replace("%3D", "=").replace("%2F", "/");
                let items: Vec<_> = cluster.secrets.lock().unwrap().values().filter(|secret| {
                    secret["metadata"]["labels"].as_object().is_some_and(|labels| labels.iter().any(|(key, value)| selector.ends_with(&format!("{key}={}", value.as_str().unwrap_or_default()))))
                }).cloned().collect();
                return ok(serde_json::json!({"apiVersion": "v1", "kind": "SecretList", "metadata": {}, "items": items}));
            }
            if let Some(name) = path.rsplit_once("/secrets/").map(|(_, name)| name.to_owned()) {
                if method == Method::GET {
                    return match cluster.secrets.lock().unwrap().get(&name) { Some(secret) => ok(secret.clone()), None => status(404, "NotFound") };
                }
                if method == Method::DELETE {
                    cluster.secrets.lock().unwrap().remove(&name);
                    return ok(serde_json::json!({"kind": "Status", "apiVersion": "v1", "status": "Success"}));
                }
            }
            if path.ends_with("/jobs") && method == Method::POST {
                if cluster.retain_jobs && !cluster.reject_jobs {
                    let name = body["metadata"]["name"].as_str().unwrap().to_owned();
                    let mut jobs = cluster.jobs.lock().unwrap();
                    if jobs.contains_key(&name) { return status(409, "AlreadyExists"); }
                    jobs.insert(name, body.clone());
                }
                return if cluster.reject_jobs { status(422, "Invalid") } else { (StatusCode::CREATED, axum::Json(body)) };
            }
            if path.ends_with("/jobs") && method == Method::GET {
                let selector = uri.query().unwrap_or_default().replace("%3D", "=").replace("%2F", "/");
                let jobs: Vec<_> = cluster.jobs.lock().unwrap().values().filter(|job| {
                    job["metadata"]["labels"].as_object().is_some_and(|labels| labels.iter().any(|(key, value)| selector.ends_with(&format!("{key}={}", value.as_str().unwrap_or_default()))))
                }).cloned().collect();
                return ok(serde_json::json!({"apiVersion": "batch/v1", "kind": "JobList", "metadata": {}, "items": jobs}));
            }
            if cluster.retain_jobs && method == Method::DELETE
                && let Some((_, name)) = path.rsplit_once("/jobs/") {
                cluster.jobs.lock().unwrap().remove(name);
                return ok(serde_json::json!({"kind": "Status", "apiVersion": "v1", "status": "Success"}));
            }
            if cluster.retain_jobs && method == Method::GET
                && let Some((_, name)) = path.rsplit_once("/jobs/") {
                return match cluster.jobs.lock().unwrap().get(name) {
                    Some(job) => ok(job.clone()),
                    None => status(404, "NotFound"),
                };
            }
            status(404, "NotFound")
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(handle).with_state(cluster.clone());
        tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = kube::Client::try_from(kube::Config::new(format!("http://{address}").parse().unwrap())).unwrap();
        let api = |group: &str, kind: &str| Api::<DynamicObject>::namespaced_with(client.clone(), "ns", &ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk(group, "v1", kind)));
        (KubernetesJobClient { jobs: api("batch", "Job"), secrets: api("", "Secret"), pods: api("", "Pod"), namespace: "ns".into() }, cluster)
    }

    include!("controller_quota_driver.rs");

    const LOCKED_CREDENTIAL_ROUTE: &str = "POST /repos/r1/agent-runs/run-1/registry-pull-credential";
    const LOCKED_CREDENTIAL: &str = r#"{"registry_host":"registry.corp:5000","username":"puller","password":"pw:with:colons"}"#;

    fn created(cluster: &FakeCluster, kind: &str) -> Vec<serde_json::Value> {
        cluster.requests.lock().unwrap().iter().filter(|(method, path, _)| method == "POST" && path.ends_with(kind)).map(|(_, _, body)| body.clone()).collect()
    }

    /// REQ-ARI-008: the recovery Job of a run with a profile names the run's pull Secret in `imagePullSecrets`; the Secret is made from the
    /// credentials the platform issues for THIS run, before anything else is created; the password is in the Secret and nowhere in the Job
    /// or the recovery Secret; and the Secret goes away with the run's other Secrets.
    #[tokio::test]
    async fn the_recovery_job_pulls_with_the_runs_pull_secret_which_goes_with_the_runs_other_secrets() {
        let (kubernetes, cluster) = fake_cluster(false).await;
        let (base, asked) = recording_platform(vec![(LOCKED_CREDENTIAL_ROUTE, "200 OK", LOCKED_CREDENTIAL)]).await;
        let platform = PlatformTaskClient::new(&base, "pat").unwrap();
        let spec = test_job_spec();
        kubernetes.create_recovery_with(&spec, &resumed(Some(("coder", 3))), &recovery_worker_config(&resumed(Some(("coder", 3)))), &platform).await.unwrap();

        assert_eq!(*asked.lock().unwrap(), vec![LOCKED_CREDENTIAL_ROUTE.to_owned()], "the credentials are asked for the resumed run");
        let secrets = created(&cluster, "/secrets");
        let names: Vec<_> = secrets.iter().map(|secret| secret["metadata"]["name"].as_str().unwrap().to_owned()).collect();
        assert_eq!(names, vec![pull_secret_name("run-1"), "agent-recovery-run-1".to_owned()], "the pull Secret first, then the recovery Secret");
        assert_eq!(secrets[0]["type"], "kubernetes.io/dockerconfigjson");
        let jobs = created(&cluster, "/jobs");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["spec"]["template"]["spec"]["imagePullSecrets"], serde_json::json!([{"name": pull_secret_name("run-1")}]));
        let job = jobs[0].to_string();
        assert!(!job.contains("pw:with:colons") && !job.contains("puller"), "the credentials are in the pull Secret, not in the Job: {job}");
        assert!(!secrets[1].to_string().contains("pw:with:colons"), "nor in the recovery Secret");

        kubernetes.delete_recovery_secret_for_run("run-1").await.unwrap();
        assert!(cluster.secrets.lock().unwrap().is_empty(), "both Secrets of the run are gone: {:?}", cluster.secrets.lock().unwrap().keys().collect::<Vec<_>>());
    }

    /// REQ-ARI-008: a refusal of the platform creates no Job -- and no Secret either; a run without a profile is not asked at all (the
    /// platform answers such a run with a refusal) and its Job has no `imagePullSecrets`.
    #[tokio::test]
    async fn a_refusal_of_the_platform_creates_no_recovery_job_and_a_run_without_a_profile_is_not_asked() {
        let (kubernetes, cluster) = fake_cluster(false).await;
        let (base, asked) = recording_platform(vec![(LOCKED_CREDENTIAL_ROUTE, "409 Conflict", r#"{"error":"the registry of the run's image is no longer in the catalog"}"#)]).await;
        let platform = PlatformTaskClient::new(&base, "pat").unwrap();
        let spec = test_job_spec();
        let error = kubernetes.create_recovery_with(&spec, &resumed(Some(("coder", 3))), &recovery_worker_config(&resumed(Some(("coder", 3)))), &platform).await.unwrap_err().to_string();
        assert!(error.contains("409") && error.contains("run-1"), "{error}");
        assert!(created(&cluster, "/jobs").is_empty() && created(&cluster, "/secrets").is_empty(), "nothing is created after a refusal");

        kubernetes.create_recovery_with(&spec, &resumed(None), &recovery_worker_config(&resumed(None)), &platform).await.unwrap();
        assert_eq!(asked.lock().unwrap().len(), 1, "only the first run was asked: a run without a profile takes none");
        let jobs = created(&cluster, "/jobs");
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0]["spec"]["template"]["spec"].get("imagePullSecrets").is_none(), "{}", jobs[0]);
        assert_eq!(created(&cluster, "/secrets").len(), 1, "the recovery Secret only");
    }

    /// REQ-ARI-008: a Job the cluster refuses leaves no pull Secret behind, as it leaves no recovery Secret.
    #[tokio::test]
    async fn a_recovery_job_the_cluster_refuses_leaves_no_secret() {
        let (kubernetes, cluster) = fake_cluster(true).await;
        let (base, _) = recording_platform(vec![(LOCKED_CREDENTIAL_ROUTE, "200 OK", LOCKED_CREDENTIAL)]).await;
        let platform = PlatformTaskClient::new(&base, "pat").unwrap();
        let spec = test_job_spec();
        assert!(kubernetes.create_recovery_with(&spec, &resumed(Some(("coder", 3))), &recovery_worker_config(&resumed(Some(("coder", 3)))), &platform).await.is_err());
        assert_eq!(created(&cluster, "/secrets").len(), 2, "both were made before the Job was tried");
        assert!(cluster.secrets.lock().unwrap().is_empty(), "and both were removed: {:?}", cluster.secrets.lock().unwrap().keys().collect::<Vec<_>>());
    }

    #[derive(Default)]
    struct RecordingExecutionAdapter {
        existing: std::sync::Mutex<std::collections::HashSet<String>>,
        lookups: std::sync::Mutex<Vec<String>>,
    }

    impl AgentExecutionAdapter for RecordingExecutionAdapter {
        async fn submit(&self, _request: ManagedCreateRequest<'_>) -> anyhow::Result<()> {
            anyhow::bail!("the test submits through the response-loss closure")
        }

        async fn submit_recovery(
            &self,
            _spec: &agent_controller_core::ManagedJobSpec,
            _recovery: &ResumedAgentRun,
            _deployment: &agent_controller_core::ModelDeployment,
            _worker_platform_base_url: &str,
            _platform: &PlatformTaskClient,
        ) -> anyhow::Result<()> {
            anyhow::bail!("the test does not submit checkpoint recovery")
        }

        async fn lookup(
            &self,
            idempotency_key: &str,
        ) -> anyhow::Result<Option<AgentExecutionReference>> {
            self.lookups.lock().unwrap().push(idempotency_key.to_owned());
            let existing = self.existing.lock().unwrap();
            Ok(existing.contains(idempotency_key).then(|| AgentExecutionReference {
                operation_ref: format!("job-{idempotency_key}"),
                idempotency_key: idempotency_key.to_owned(),
            }))
        }

        async fn observe(
            &self,
            _operation: &AgentExecutionReference,
        ) -> anyhow::Result<Option<agent_controller_core::ObservedJob>> {
            Ok(Some(agent_controller_core::ObservedJob {
                name: "job-retry:parent:2".into(),
                operation_key: "retry:parent:2".into(),
                phase: agent_controller_core::JobPhase::Pending,
            }))
        }

        async fn cancel(
            &self,
            _operation: &AgentExecutionReference,
        ) -> anyhow::Result<AgentExecutionCancellation> {
            Ok(AgentExecutionCancellation::Confirmed)
        }
    }

    #[tokio::test]
    async fn cancellation_without_a_managed_operation_skips_adapter_lookup() {
        let adapter = RecordingExecutionAdapter::default();
        let result = cancel_product_process_operation(&adapter, None).await.unwrap();

        assert_eq!(result, AgentExecutionCancellation::Confirmed);
        assert!(adapter.lookups.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_lost_submit_response_is_recovered_by_the_same_operation_key() {
        let adapter = RecordingExecutionAdapter::default();
        let submits = std::sync::atomic::AtomicUsize::new(0);
        let first = submit_managed_once(&adapter, "retry:parent:2", || async {
            adapter
                .existing
                .lock()
                .unwrap()
                .insert("retry:parent:2".into());
            submits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            anyhow::bail!("submit response was lost after the Job was accepted")
        })
        .await;
        assert!(first.is_err());
        let error = first.unwrap_err();
        assert_eq!(start_failure_code(&error, StartDiagnosticCode::JobSubmitUnknown), StartDiagnosticCode::JobSubmitUnknown);

        submit_managed_once(&adapter, "retry:parent:2", || async {
            submits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(submits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_lost_submit_recovery_cancels_the_one_owned_job_before_confirming_requeue() {
        let (kubernetes, cluster) = fake_cluster_with_job_retention(false, true).await;
        let operation_key = "managed:r:t";
        let mut spec = test_job_spec();
        spec.operation_key = operation_key.into();
        let submits = std::sync::atomic::AtomicUsize::new(0);
        let accepted = submit_managed_once(&kubernetes, operation_key, || async {
            submits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            kubernetes.create(&spec).await?;
            anyhow::bail!("submit response was lost after Kubernetes accepted the Job")
        }).await;
        assert!(accepted.is_err(), "the lost response remains an unknown submit result");
        assert_eq!(cluster.jobs.lock().unwrap().len(), 1, "the accepted request created one actual disposable Job");
        submit_managed_once(&kubernetes, operation_key, || async {
            submits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            kubernetes.create(&spec).await
        }).await.unwrap();
        assert_eq!(submits.load(std::sync::atomic::Ordering::SeqCst), 1, "lookup reuses the accepted Job instead of dispatching a second one");

        let recovery = r#"[{"id":"rec-1","repo_id":"r","task_id":"t","run_id":"run-1","operation_key":"managed:r:t","status":"requested"}]"#;
        let (base, seen) = recording_platform(vec![
            ("GET /managed-task-recoveries/due", "200 OK", recovery),
            ("GET /repos/r/agent-runs/run-1", "200 OK", r#"{"status":"created"}"#),
            ("POST /repos/r/agent-runs/run-1/transition", "200 OK", "{}"),
            ("POST /repos/r/tasks/t/recoveries/rec-1/status", "200 OK", "{}"),
            ("POST /repos/r/tasks/t/recoveries/rec-1/confirmation", "200 OK", "{}"),
        ]).await;
        let platform = PlatformTaskClient::new(&base, "pat").unwrap();
        reconcile_managed_task_recoveries(&platform, &kubernetes, &kubernetes).await.unwrap();
        assert!(cluster.jobs.lock().unwrap().is_empty(), "the first sweep requests deletion and leaves the recovery pending until a later absence observation");
        let first_sweep = seen.lock().unwrap().clone();
        assert!(first_sweep.iter().any(|request| request.starts_with("POST /repos/r/tasks/t/recoveries/rec-1/status")));
        assert!(!first_sweep.iter().any(|request| request.ends_with("/confirmation")), "a delete request alone is not stop confirmation");

        seen.lock().unwrap().clear();
        reconcile_managed_task_recoveries(&platform, &kubernetes, &kubernetes).await.unwrap();
        let second_sweep = seen.lock().unwrap().clone();
        assert!(second_sweep.iter().any(|request| request.ends_with("/confirmation")), "only the later lookup that sees absence confirms recovery");
        assert!(second_sweep.iter().any(|request| request.ends_with("/transition")), "the stopped old Run is terminal before the task can requeue");
    }

    /// reopen-operation-key-collision: a returned task's new attempt runs under a NEW operation key, and the completed Job
    /// of the old generation -- still in the cluster under the old key -- must not be mistaken for the new attempt's Job.
    /// This drives the real creation/lookup path against a disposable Kubernetes API: the old key's lookup finds the
    /// completed Job and would wait on it forever (the live incident: `job_confirmed`, the run never started), the new
    /// attempt's key finds nothing, creates its own Job, and the old Job is neither adopted, waited on, nor deleted.
    #[tokio::test]
    async fn a_reopened_attempt_creates_its_own_job_and_never_adopts_the_old_generations_completed_one() {
        let (kubernetes, cluster) = fake_cluster_with_job_retention(false, true).await;
        let old_key = "managed:repo-1:task-1";
        let old_job = "agent-managed-repo-1-task-1";
        cluster.jobs.lock().unwrap().insert(old_job.into(), serde_json::json!({
            "apiVersion": "batch/v1", "kind": "Job",
            "metadata": {"name": old_job, "namespace": "ns",
                "labels": {"platform.example/operation-key": label_value(old_key)},
                "annotations": {"platform.example/operation-key": old_key}},
            "status": {"succeeded": 1}
        }));

        // The trap the reservation must not set: with the old generation's key, the controller's own lookup finds the
        // completed Job and reports it as the attempt's environment instead of creating one.
        let mut stale = test_job_spec();
        stale.operation_key = old_key.into();
        stale.name = old_job.into();
        let observed = kubernetes.list_by_operation_key(old_key).await.unwrap();
        assert_eq!(observed, vec![agent_controller_core::ObservedJob { name: old_job.into(), operation_key: old_key.into(), phase: agent_controller_core::JobPhase::Succeeded }]);
        assert_eq!(kubernetes.reconcile(true, stale).await.unwrap(), agent_controller_core::ReconcileAction::Wait(old_job.into()), "the base key's completed Job is the old generation's: reconciling with it would wait forever and never create the attempt's Job");

        // The fix's actual path: the new attempt's own key sees the old generation's Job as absent, creates a new Job,
        // and adopts only the new Job on every later reconciliation.
        let new_key = format!("{old_key}:attempt-2");
        let mut fresh = test_job_spec();
        fresh.operation_key = new_key.clone();
        fresh.name = agent_controller_core::kubernetes_label_value(&format!("agent-{new_key}"));
        assert!(kubernetes.list_by_operation_key(&new_key).await.unwrap().is_empty(), "the lookup by the new attempt's key rejects the old generation");
        let action = kubernetes.reconcile(true, fresh.clone()).await.unwrap();
        assert_eq!(action, agent_controller_core::ReconcileAction::Create(fresh.clone()), "a new attempt with its own key creates its Job: {action:?}");
        let names: Vec<String> = cluster.jobs.lock().unwrap().keys().cloned().collect();
        assert_eq!(names.len(), 2, "the old completed Job stays and the attempt's Job is created: {names:?}");
        assert!(names.iter().any(|name| name == old_job) && names.iter().any(|name| name == &fresh.name), "both generations are distinct Jobs with distinct keys: {names:?}");
        let adopted = kubernetes.reconcile(true, fresh.clone()).await.unwrap();
        assert_eq!(adopted, agent_controller_core::ReconcileAction::Adopt(agent_controller_core::ObservedJob {
            name: fresh.name.clone(), operation_key: new_key, phase: agent_controller_core::JobPhase::Pending,
        }), "the next reconciliation adopts the attempt's own Job by its own key");
    }

    #[tokio::test]
    async fn start_diagnostics_observe_worker_failure_and_pending_through_kubernetes() {
        use axum::{body::Bytes, http::{Method, Uri}};
        async fn platform(State(facts): State<Arc<Mutex<Vec<serde_json::Value>>>>, method: Method, uri: Uri, body: Bytes) -> axum::Json<serde_json::Value> {
            if uri.path().ends_with("/start-diagnostics") {
                facts.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            }
            if method == Method::GET { axum::Json(serde_json::json!({"status": "created", "agent_task_id": "t"})) }
            else { axum::Json(serde_json::json!({})) }
        }
        async fn kubernetes(State(status): State<serde_json::Value>, uri: Uri) -> axum::Json<serde_json::Value> {
            if uri.path().ends_with("/jobs") {
                axum::Json(serde_json::json!({"kind": "JobList", "apiVersion": "batch/v1", "metadata": {}, "items": [{
                    "apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": "worker", "namespace": "ns",
                        "labels": {"platform.example/managed-run": "run-1", "platform.example/managed-repo": "r", "platform.example/managed-task": "t"},
                        "annotations": {"platform.example/operation-key": "managed:r:t"}}, "status": status
                }]}))
            } else { axum::Json(serde_json::json!({"kind": "SecretList", "apiVersion": "v1", "metadata": {}, "items": []})) }
        }
        for (status, expected) in [(serde_json::json!({"failed": 1}), "worker_start_failed"), (serde_json::json!({}), "worker_start_pending")] {
            let facts = Arc::new(Mutex::new(Vec::new()));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let app = Router::new().fallback(platform).with_state(facts.clone());
            let platform_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new().fallback(kubernetes).with_state(status);
            let kube_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
            let _ = rustls::crypto::ring::default_provider().install_default();
            let client = kube::Client::try_from(kube::Config::new(format!("http://{address}").parse().unwrap())).unwrap();
            let api = |group: &str, kind: &str| Api::<DynamicObject>::namespaced_with(client.clone(), "ns", &ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk(group, "v1", kind)));
            let cluster = KubernetesJobClient { jobs: api("batch", "Job"), secrets: api("", "Secret"), pods: api("", "Pod"), namespace: "ns".into() };
            cluster.managed_jobs(&PlatformTaskClient::new(&base, "pat").unwrap()).await.unwrap();
            let recorded = facts.lock().unwrap();
            assert!(recorded.iter().any(|fact| fact["code"] == expected && fact["run_id"] == "run-1" && fact["operation_key"] == "managed:r:t"), "{recorded:?}");
            platform_server.abort(); kube_server.abort();
        }
    }

    /// A managed Job whose Agent Run has already ended is not restarted by a diagnostic: an ended run has nothing left to be told,
    /// the platform answers such a write with 400, and the sweep runs every few seconds, so the warning would never stop. A Job whose
    /// run has not ended still reports its failed start.
    #[tokio::test]
    async fn an_ended_run_takes_no_start_diagnostic_from_a_failed_job_but_an_unfinished_one_does() {
        use axum::{body::Bytes, http::{Method, Uri}};
        async fn platform(State(facts): State<Arc<Mutex<Vec<serde_json::Value>>>>, method: Method, uri: Uri, body: Bytes) -> axum::Json<serde_json::Value> {
            if uri.path().ends_with("/start-diagnostics") {
                facts.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            }
            if method == Method::GET { axum::Json(serde_json::json!({"status": "failed", "agent_task_id": "t"})) }
            else { axum::Json(serde_json::json!({})) }
        }
        async fn kubernetes(State(status): State<serde_json::Value>, uri: Uri) -> axum::Json<serde_json::Value> {
            if uri.path().ends_with("/jobs") {
                axum::Json(serde_json::json!({"kind": "JobList", "apiVersion": "batch/v1", "metadata": {}, "items": [{
                    "apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": "worker", "namespace": "ns",
                        "labels": {"platform.example/managed-run": "run-1", "platform.example/managed-repo": "r", "platform.example/managed-task": "t"},
                        "annotations": {"platform.example/operation-key": "managed:r:t"}}, "status": status
                }]}))
            } else { axum::Json(serde_json::json!({"kind": "SecretList", "apiVersion": "v1", "metadata": {}, "items": []})) }
        }
        let facts = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(platform).with_state(facts.clone());
        let platform_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(kubernetes).with_state(serde_json::json!({"failed": 1}));
        let kube_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = kube::Client::try_from(kube::Config::new(format!("http://{address}").parse().unwrap())).unwrap();
        let api = |group: &str, kind: &str| Api::<DynamicObject>::namespaced_with(client.clone(), "ns", &ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk(group, "v1", kind)));
        let cluster = KubernetesJobClient { jobs: api("batch", "Job"), secrets: api("", "Secret"), pods: api("", "Pod"), namespace: "ns".into() };
        // The run is read as `failed` above: the sweep must report nothing of the start to it.
        cluster.managed_jobs(&PlatformTaskClient::new(&base, "pat").unwrap()).await.unwrap();
        platform_server.abort(); kube_server.abort();
        let recorded = facts.lock().unwrap();
        assert!(recorded.is_empty(), "an ended run takes no start diagnostic: {recorded:?}");
    }

    /// run-time-limits 1.1 (REQ-RTL-004): the sweep closes the run of a failed managed Job under the outcome the cluster's records give:
    /// a pod killed for memory is `job_oom`, a Job past its deadline is `job_deadline`, a worker that exits with an error is `job_failed`.
    /// The Job and pod answered are the recorded ones (`tests/fixtures/failed-job-*.json`), through the real sweep and its HTTP calls.
    #[tokio::test]
    async fn the_sweep_closes_a_failed_job_under_the_outcome_its_records_give() {
        use axum::{body::Bytes, http::{Method, Uri}};
        type Recorded = Arc<Mutex<Vec<serde_json::Value>>>;
        async fn platform(State(transitions): State<Recorded>, method: Method, uri: Uri, body: Bytes) -> axum::Json<serde_json::Value> {
            if method == Method::POST && uri.path().ends_with("/transition") {
                transitions.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            }
            if method == Method::GET { axum::Json(serde_json::json!({"status": "running", "agent_task_id": "t"})) } else { axum::Json(serde_json::json!({})) }
        }
        async fn kubernetes(State(recorded): State<serde_json::Value>, uri: Uri) -> axum::Json<serde_json::Value> {
            let path = uri.path();
            if path.ends_with("/jobs") {
                axum::Json(serde_json::json!({"kind": "JobList", "apiVersion": "batch/v1", "metadata": {}, "items": [recorded["job"].clone()]}))
            } else if path.ends_with("/pods") {
                axum::Json(serde_json::json!({"kind": "PodList", "apiVersion": "v1", "metadata": {}, "items": recorded["pods"].clone()}))
            } else {
                axum::Json(serde_json::json!({"kind": "SecretList", "apiVersion": "v1", "metadata": {}, "items": []}))
            }
        }
        let cases = [
            (include_str!("../tests/fixtures/failed-job-oom.json"), "job_oom"),
            (include_str!("../tests/fixtures/failed-job-deadline.json"), "job_deadline"),
            (include_str!("../tests/fixtures/failed-job-exit1.json"), "job_failed"),
        ];
        for (text, expected) in cases {
            let recorded: serde_json::Value = serde_json::from_str(text).unwrap();
            let transitions: Recorded = Arc::new(Mutex::new(Vec::new()));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let app = Router::new().fallback(platform).with_state(transitions.clone());
            let platform_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new().fallback(kubernetes).with_state(recorded);
            let kube_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
            let _ = rustls::crypto::ring::default_provider().install_default();
            let client = kube::Client::try_from(kube::Config::new(format!("http://{address}").parse().unwrap())).unwrap();
            let api = |group: &str, kind: &str| Api::<DynamicObject>::namespaced_with(client.clone(), "ns", &ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk(group, "v1", kind)));
            let cluster = KubernetesJobClient { jobs: api("batch", "Job"), secrets: api("", "Secret"), pods: api("", "Pod"), namespace: "ns".into() };
            cluster.managed_jobs(&PlatformTaskClient::new(&base, "pat").unwrap()).await.unwrap();
            platform_server.abort(); kube_server.abort();
            let seen = transitions.lock().unwrap();
            assert_eq!(seen.len(), 1, "one closing transition: {seen:?}");
            assert_eq!((seen[0]["status"].as_str(), seen[0]["outcome"].as_str()), (Some("failed"), Some(expected)), "{seen:?}");
        }
    }

    /// REQ-STS-003: an open task without an intent goes through the same selection as the event that opened it. With no profile
    /// to take it the reason is recorded, nothing is reserved, and the task stays offered. A task `plan_for` would not plan (no agent tag,
    /// whatever plan stands behind it) is not touched.
    #[tokio::test]
    async fn an_open_task_without_an_intent_is_dispatched_like_its_event_and_waits_with_a_reason() {
        let (base, seen) = recording_platform(vec![(
            "GET /managed-job-intents/undispatched-tasks",
            "200 OK",
            r#"[{"task_id":"t1","repo_id":"r","skill_tags":["coding"],"coding_ready":false},
                {"task_id":"t2","repo_id":"r","skill_tags":[],"coding_ready":false},
                {"task_id":"t3","repo_id":"r","skill_tags":["agent:deepseek-v4-pro"],"coding_ready":false},
                {"task_id":"t4","repo_id":"r","skill_tags":["claude-manual"],"coding_ready":true},
                {"task_id":"t5","repo_id":"r","skill_tags":[],"coding_ready":true}]"#,
        ), ("POST /repos/r/tasks/t1/dispatch-evaluation", "200 OK", "{}"), ("POST /repos/r/tasks/t3/dispatch-evaluation", "200 OK", "{}")]).await;
        let client = PlatformTaskClient::new(&base, "token").unwrap();
        let metrics = ControllerMetrics::default();
        metrics.catalog.seed_env(Some(agent_controller_core::DispatchCatalog::default()));
        let managed = agent_controller_core::ControllerConfig { enabled: true, mode: agent_controller_core::DispatchMode::Managed };

        let dispatched = dispatch_undispatched_tasks(&client, &metrics, &managed).await.unwrap();

        let seen = seen.lock().unwrap().clone();
        assert!(seen.contains(&"POST /repos/r/tasks/t1/dispatch-evaluation".to_owned()), "the tagged task is selected: {seen:?}");
        assert!(seen.contains(&"POST /repos/r/tasks/t3/dispatch-evaluation".to_owned()), "the task that names an agent is selected: {seen:?}");
        for untouched in ["/t2", "/t4", "/t5"] {
            assert!(!seen.iter().any(|request| request.contains(untouched)), "a task that does not ask for an agent is not touched, plan or not: {untouched} {seen:?}");
        }
        assert!(!seen.iter().any(|request| request.contains("managed-job-intents") && request.starts_with("POST")), "no profile took it, so nothing is reserved: {seen:?}");
        assert_eq!(dispatched, 2, "both reached the selection path and returned");
    }

    /// Only managed mode dispatches: with the controller in external mode the platform's offer is ignored.
    #[tokio::test]
    async fn open_tasks_are_not_dispatched_unless_the_controller_manages_workers() {
        let (base, seen) = recording_platform(vec![(
            "GET /managed-job-intents/undispatched-tasks",
            "200 OK",
            r#"[{"task_id":"t1","repo_id":"r","skill_tags":["coding"],"coding_ready":false}]"#,
        )]).await;
        let client = PlatformTaskClient::new(&base, "token").unwrap();
        let metrics = ControllerMetrics::default();
        metrics.catalog.seed_env(Some(agent_controller_core::DispatchCatalog::default()));
        let external = agent_controller_core::ControllerConfig { enabled: true, mode: agent_controller_core::DispatchMode::External };

        assert_eq!(dispatch_undispatched_tasks(&client, &metrics, &external).await.unwrap(), 0);
        assert_eq!(seen.lock().unwrap().clone(), vec!["GET /managed-job-intents/undispatched-tasks".to_owned()]);
    }

    /// A platform that answers the offer with an error is reported, not taken for an empty offer.
    #[tokio::test]
    async fn a_failed_offer_is_an_error_and_not_an_empty_one() {
        let (base, _) = recording_platform(vec![("GET /managed-job-intents/undispatched-tasks", "500 Internal Server Error", "{}")]).await;
        let client = PlatformTaskClient::new(&base, "token").unwrap();
        let managed = agent_controller_core::ControllerConfig { enabled: true, mode: agent_controller_core::DispatchMode::Managed };
        assert!(dispatch_undispatched_tasks(&client, &ControllerMetrics::default(), &managed).await.is_err());
    }

    /// A profile or Runtime that is missing from the catalog for a while must not end the waiting intents: the tasks queued for
    /// tonight keep their place. Only an intent that already ran under the profile is ended.
    #[tokio::test]
    async fn an_intent_that_never_began_waits_for_its_profile_and_one_that_ran_is_ended() {
        let (base, seen) = recording_platform(vec![("POST /repos/r/managed-job-intents/i", "200 OK", "{}")]).await;
        let client = PlatformTaskClient::new(&base, "token").unwrap();
        let error = anyhow::anyhow!("durable intent references unavailable runtime p@1");
        let intent = |run_id: Option<&str>, state: &str| ManagedJobIntent {
            id: "i".into(), repo_id: "r".into(), task_id: "t".into(), dedup_key: "d".into(), operation_key: "o".into(),
            profile_id: "p".into(), profile_version: 1, attempt: 1, run_id: run_id.map(str::to_owned), state: state.into(),
            last_error: None, selection_explanation: None, lease_owner: Some("lease".into()), next_reconcile_at: None, retry_at: None, process: None,
        };
        // The platform is written to only under a lease this controller holds.
        cache_intent_lease(&client, intent(None, "pending"));

        assert_eq!(settle_intent_without_profile(&client, &intent(None, "pending"), &error).await, "pending", "never began: waits");
        assert_eq!(settle_intent_without_profile(&client, &intent(Some("run-1"), "run_created"), &error).await, "blocked", "has a run: ended");
        assert_eq!(settle_intent_without_profile(&client, &intent(None, "run_created"), &error).await, "blocked", "past pending without a run: ended");
        assert_eq!(seen.lock().unwrap().len(), 3, "each answer is written to the platform");
    }

    /// A resume that already succeeded through the external route leaves the
    /// fence occupied. The platform returns the existing continuation with a
    /// fresh grant; the controller must accept that as a resume instead of
    /// dropping the recovery event and leaving the continuation without a Job.
    #[tokio::test]
    async fn a_resume_conflict_with_an_existing_continuation_is_accepted() {
        let body = r#"{"repo_id":"r","run_id":"child","parent_run_id":"parent","task_id":"t","repository_change_id":"c","task_prompt":"p","checkpoint_id":"cp","fencing_epoch":2,"grant_token":"pat_x","workspace":{"branch":"b","ref":"refs/heads/b","base_sha":"a","commit_sha":"b"}}"#;
        let (base, _) = recording_platform(vec![("POST /repos/r/agent-runs/parent/checkpoints/cp/resume", "409 Conflict", body)]).await;
        let client = PlatformTaskClient::new(&base, "token").unwrap();
        let resumed = client.resume_checkpoint("r", "parent", "cp").await.expect("a conflict carrying the existing continuation is a resume");
        assert_eq!(resumed.run_id, "child");
        assert_eq!(resumed.grant_token, "pat_x");
    }
}
