Warning: truncated output (original token count: 82338)
Total output lines: 6360

#![cfg(feature = "controller")]

//! Runtime boundary for the optional managed-agent controller process.

mod catalog_sync;
pub use catalog_sync::{CatalogHandle, CatalogSource, CatalogStatus};
mod external_http;
pub use external_http::{ExternalHttpAdapter, ExternalHttpFault, ExternalHttpResponse, ExternalHttpSubmission};
mod jenkins_adapter;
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
}

#[derive(Clone, Debug)]
struct ManagedWorkerConfig {
    platform_url: String,
    repository_url: String,
    base_ref: String,
    model_url: String,
    model_id: String,
    model_tool_call_mode: String,
    /// Seconds of silence from the provider after which the worker gives a model request up: the deployment's own setting.
    model_request_timeout_seconds: u64,
    model_secret_name: String,
    model_secret_key: String,
    task_prompt: String,
    check_command: String,
    allowed_commands: String,
    command_timeout_seconds: String,
    tls_insecure: String,
    worker_mode: String,
    /// Serialized profile selected from the immutable ModelDeployment entry.
    /// None deliberately means that the worker receives no skills variable.
    skills: Option<String>,
    /// Immutable catalog content selected by the active product-process stage.
    stage_skillsets: Option<String>,
    /// Character budget for conversation history, from the deployment's
    /// `history` profile. None: the worker receives no history variable.
    history_max_chars: Option<usize>,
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
}

impl AdvisorSettings {
    /// Where the worker reads the advisor's key: from the run Secret, under its own entry, when the key lives
    /// in the platform SecretStore (the controller puts it there); from the deployment's Kubernetes Secret
    /// otherwise. Either way it is never the executor's entry.
    fn for_deployment(advisor: &agent_controller_core::ModelDeployment, run_secret: &str, kubernetes_key: &str) -> anyhow::Result<Self> {
        let (secret_name, secret_key) = match advisor.credential_ref.store.as_str() {
            "platform" => (run_secret.to_owned(), ADVISOR_KEY_IN_RUN_SECRET.to_owned()),
            "kubernetes" => (advisor.credential_ref.name.clone(), kubernetes_key.to_owned()),
            other => anyhow::bail!("advisor deployment {} uses unsupported credential store {other}", advisor.id),
        };
        Ok(Self { deployment_catalog_entity_id: advisor.id.to_string(), model_url: advisor.base_url.clone(), model_id: advisor.model_id.clone(), secret_name, secret_key, request_timeout_seconds: advisor.request_timeout_seconds.unwrap_or(agent_controller_core::DEFAULT_MODEL_REQUEST_TIMEOUT_SECONDS) })
    }
}

/// What the worker needs to call the advisor: its model, and where its key comes from. The key is the
/// advisor deployment's own -- the worker never reuses its executor key or the run's grant for it.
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
    resolved_skillsets: Option<&'a serde_json::Value>,
    worker_platform_base_url: &'a str,
    role: agent_controller_core::ProfileRole,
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

/// Key of the model API key inside the per-run Secret (the grant is under `token`).
const MODEL_KEY_IN_RUN_SECRET: &str = "model_api_key";
/// Key of the advisor's API key inside the per-run Secret, beside the executor's.
const ADVISOR_KEY_IN_RUN_SECRET: &str = "advisor_api_key";

/// The immutable per-run Secret: the run's grant and, when the deployment's key
/// lives in the platform SecretStore, that key. Both go away with the run.
fn managed_run_secret(name: &str, run_id: &str, grant_token: &str, model_api_key: Option<&str>, advisor_api_key: Option<&str>) -> serde_json::Value {
    let mut data = serde_json::json!({"token": grant_token});
    if let Some(key) = model_api_key {
        data[MODEL_KEY_IN_RUN_SECRET] = key.into();
    }
    if let Some(key) = advisor_api_key {
        data[ADVISOR_KEY_IN_RUN_SECRET] = key.into();
    }
    serde_json::json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": name, "labels": {
            "app.kubernetes.io/name": "managed-agent",
            "platform.example/managed-run": label_value(run_id),
        }},
        "type": "Opaque",
        "immutable": true,
        "stringData": data,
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
    fn from_env(platform_url: &str, task_prompt: Option<&str>) -> anyhow::Result<Self> {
        Self::build(platform_url, task_prompt, &|name| std::env::var(name).ok(), None)
    }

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

        let tool_call_mode = match deployment {
            Some(deployment) => tool_call_mode_for(&deployment.compatibility_profile)?.to_owned(),
            None => env("APP_WORKER_MODEL_TOOL_CALL_MODE").unwrap_or_else(|| "standard".into()),
        };
        let mut config = Self {
            platform_url: platform_url.to_owned(),
            // The repository to clone is the task's, found when the Job is created (`PlatformTaskClient::repository_checkout`);
            // what stands here is only the value of a deployment that still sets it, never required.
            repository_url: env("APP_WORKER_REPOSITORY_URL").unwrap_or_default(),
            base_ref: env("APP_WORKER_BASE_REF").unwrap_or_else(|| "master".into()),
            model_url: model("APP_WORKER_MODEL_URL", deployment.map(|d| d.base_url.clone()))?,
            model_id: model("APP_WORKER_MODEL_ID", deployment.map(|d| d.model_id.clone()))?,
            model_tool_call_mode: tool_call_mode,
            model_request_timeout_seconds: deployment.and_then(|d| d.request_timeout_seconds).unwrap_or(agent_controller_core::DEFAULT_MODEL_REQUEST_TIMEOUT_SECONDS),
            model_secret_name: model("APP_WORKER_MODEL_SECRET_NAME", deployment.map(|d| d.credential_ref.name.clone()))?,
            model_secret_key: env("APP_WORKER_MODEL_SECRET_KEY").unwrap_or_else(|| "api_key".into()),
            task_prompt,
            // Not required: the repository may name its own check (`.platform/agent.yaml`, read by the worker after the clone).
            check_command: env("APP_WORKER_CHECK_COMMAND").unwrap_or_default(),
            allowed_commands: env("APP_WORKER_ALLOWED_COMMANDS").unwrap_or_else(|| "cargo,git".into()),
            command_timeout_seconds,
            tls_insecure: env("APP_WORKER_TLS_INSECURE").unwrap_or_else(|| "false".into()),
            worker_mode: "coding".into(),
            skills: None,
            stage_skillsets: None,
            history_max_chars: None,
            validation_image: env("APP_WORKER_VALIDATION_IMAGE").filter(|image| !image.trim().is_empty()),
            evidence_test_command: env("APP_WORKER_EVIDENCE_TEST_COMMAND").filter(|command| !command.trim().is_empty()),
            process: None,
            advisor: None,
            deployment_trace: None,
        };
        if let Some(deployment) = deployment {
            config.skills = deployment.skills.as_ref().map(serde_json::to_string).transpose()?;
            config.history_max_chars = deployment.history.as_ref().map(|h| h.max_chars);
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
) -> Result<agent_controller_core::ProfileSelection, String> {
    let requirements = agent_controller_core::TaskRequirements {
        required_capabilities: Vec::new(),
        optional_capabilities: Vec::new(),
        minimum_isolation: agent_controller_core::IsolationClass::Standard,
    };
    let (catalog, pinned) = match (recovery.profile_id.as_deref(), recovery.profile_version) {
        (None, None) => return catalog.select(&requirements).map_err(|error| format!("no eligible worker profile: {error:?}")),
        // A profile without a version would resolve to the current one: the platform sends both or neither.
        (Some(id), Some(version)) => (catalog.for_profile(id, Some(version)), format!("{id}@{version}")),
        _ => return Err("the resumed run names a profile without its version, or a version without its profile".into()),
    };
    catalog.select(&requirements).map_err(|error| match error {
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
    status: String,
    #[serde(default)]
    outcome: Option<String>,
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
        let secrets = Api::namespaced_with(client, &namespace, &secret_resource);
        Ok(Self {
            jobs,
            secrets,
            namespace,
        })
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
        let ManagedCreateRequest {
            spec,
            deployment,
            repo_id,
            run_id,
            task_id,
            repository_change_id,
            grant_token,
            task_prompt,
            resolved_skillsets,
            worker_platform_base_url,
            role,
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
        let mut worker_config = ManagedWorkerConfig::from_env_for_deployment(
            worker_platform_base_url,
            task_prompt,
            deployment,
        )?;
        worker_config.stage_skillsets = resolved_skillsets
            .filter(|pins| pins.as_array().is_some_and(|items| !items.is_empty()))
            .map(serde_json::Value::to_string);
        worker_config.worker_mode = worker_mode_for(role).into();
        worker_config.process = process;
        // The repository of this task, found before anything is created: a repository the platform cannot tell stops the
        // Job from starting, it does not fall back to some other repository.
        let checkout = platform.repository_checkout(repo_id, worker_platform_base_url).await.map_err(|error| error.context("find the repository of the task to clone"))?;
        worker_config.repository_url = checkout.clone_url;
        if let Some(base_ref) = checkout.base_ref {
            worker_config.base_ref = base_ref;
        }
        let advisor_in_platform = advisor.as_ref().is_some_and(|advisor| advisor.credential_ref.store == "platform");
        let secret_name = format!("agent-managed-run-{}", label_value(run_id));
        if let Some(advisor) = &advisor {
            worker_config.advisor = Some(AdvisorSettings::for_deployment(advisor, &secret_name, &worker_config.model_secret_key)?);
        }
        let key_in_platform = deployment.credential_ref.store == "platform";
        let observed = self.list_by_operation_key(&spec.operation_key).await?;
        if observed.len() > 1 {
            anyhow::bail!("refusing to reconcile multiple Jobs for operation key {}", spec.operation_key);
        }
        if observed.len() == 1 {
            return Ok(());
        }
        if key_in_platform {
            worker_config.model_secret_name = secret_name.clone();
            worker_config.model_secret_key = MODEL_KEY_IN_RUN_SECRET.into();
        }
        let mut created_secret = false;
        match self.secrets.get(&secret_name).await {
            Ok(existing) => {
                // An immutable Secret cannot be topped up: one made without the
                // key would start a Job that fails at the model, far from the cause.
                if key_in_platform && existing.data.get("data").and_then(|d| d.get(MODEL_KEY_IN_RUN_SECRET)).is_none() {
                    anyhow::bail!("run Secret {secret_name} exists without the model key for deployment {}", deployment.id);
                }
                if advisor_in_platform && existing.data.get("data").and_then(|d| d.get(ADVISOR_KEY_IN_RUN_SECRET)).is_none() {
                    anyhow::bail!("run Secret {secret_name} exists without the advisor key");
                }
            }
            Err(error) if is_not_found(&error) => {
                let grant_token = grant_token.ok_or_else(|| anyhow::Error::new(GrantLostAfterRestart))?;
                if grant_token.trim().is_empty() {
                    anyhow::bail!("managed Agent Run did not return a grant token");
                }
                let model_key = if key_in_platform {
                    let deployment_version = i32::try_from(deployment.version)
                        .map_err(|_| anyhow::anyhow!("deployment version exceeds the platform API range"))?;
                    Some(
                        platform
                            .model_credential(repo_id, run_id, &deployment.id, deployment_version)
                            .await?,
                    )
                } else {
                    None
                };
                let advisor_key = match advisor.as_ref().filter(|advisor| advisor.credential_ref.store == "platform") {
                    Some(advisor) => {
                        let version = i32::try_from(advisor.version)
                            .map_err(|_| anyhow::anyhow!("advisor deployment version exceeds the platform API range"))?;
                        Some(platform.advisor_credential(repo_id, run_id, &advisor.id, version).await?)
                    }
                    None => None,
                };
                let secret = managed_run_secret(&secret_name, run_id, grant_token, model_key.as_deref(), advisor_key.as_deref());
                self.secrets
                    .create(&PostParams::default(), &serde_json::from_value(secret)?)
                    .await?;
                created_secret = true;
            }
            Err(error) => return Err(error.into()),
        }
        // REQ-ARI-008: the credentials of the registry of the image, as a pull Secret of this run.
        let pull_secret = self.ensure_pull_secret(platform, repo_id, run_id).await?;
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
            return Err(error.into());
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
            let phase = match observed_job(job) {
                Ok(observed) => observed.phase,
                Err(error) => {
                    tracing::warn!(job = %job_name, run_id = %run_id, %error, "skipping malformed managed Job");
                    continue;
                }
            };
            let status = match client.agent_run_status(&repo_id, &run_id).await {
                Ok(status) => status.status,
                Err(error) => {
                    tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "managed Job status could not be read; continuing sweep");
                    continue;
                }
            };
            match (phase, status.as_str()) {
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
                        tracing::warn!(job = %job_name, repo_id = %repo_id, run_id = %run_id, %error, "managed Agent Run transition failed; continuing sweep");
                    }
                }
                (agent_controller_core::JobPhase::Failed, status)
                    if !is_terminal_agent_run(status) =>
                {
                    if let Err(error) = client.transition_agent_run(&repo_id, &run_id, "failed", "managed Kubernetes Job failed", "job_failed").await {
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
        worker_platform_base_url: &str,
        platform: &PlatformTaskClient,
    ) -> anyhow::Result<()> {
        if worker_platform_base_url.trim().is_empty() {
            anyhow::bail!("worker-visible platform base URL is empty");
        }
        let mut worker_config = ManagedWorkerConfig::from_env(
            worker_platform_base_url,
            Some(&recovery.task_prompt),
        )?;
        let task = PlatformTaskClient::task_details(platform, &recovery.repo_id, &recovery.task_id).await?;
        worker_config.stage_skillsets = task.resolved_skillsets
            .filter(|pins| pins.as_array().is_some_and(|items| !items.is_empty()))
            .map(|pins| pins.to_string());
        worker_config.base_ref = recovery.workspace.branch.clone();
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
        worker_platform_base_url: &str,
        platform: &PlatformTaskClient,
    ) -> anyhow::Result<()> {
        if let Some(operation) = self.lookup(&spec.operation_key).await?
            && self.observe(&operation).await?.is_some()
        {
            return Ok(());
        }
        self.create_recovery(spec, recovery, worker_platform_base_url, platform)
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
        .filter(|tag| !tag.is_empty() && !tag.starts_with("product-process-profile:"))
        .collect();
    let (required_capabilities, optional_capabilities) = catalog.split_task_tags(organization_id, &tags);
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

fn pinned_product_process_profile(skill_tags: &[String]) -> anyhow::Result<Option<(&str, u32)>> {
    let mut selected = None;
    for tag in skill_tags {
        if let Some(binding) = tag.strip_prefix("product-process-profile:") {
            let (profile_id, version) = binding.rsplit_once('@').ok_or_else(|| anyhow::anyhow!("invalid product-process profile binding"))?;
            let version: u32 = version.parse().map_err(|_| anyhow::anyhow!("invalid product-process profile version"))?;
            if profile_id.is_empty() || version == 0 || selected.is_some() {
                anyhow::bail!("invalid or duplicate product-process profile binding");
            }
            selected = Some((profile_id, version));
        }
    }
    Ok(selected)
}

fn catalog_for_task(catalog: &agent_controller_core::DispatchCatalog, skill_tags: &[String]) -> anyhow::Result<agent_controller_core::DispatchCatalog> {
    if let Some((profile_id, version)) = pinned_product_process_profile(skill_tags)? {
        return Ok(catalog.for_profile(profile_id, Some(version)));
    }
    Ok(catalog.clone())
}

#[cfg(test)]
mod product_process_profile_tests {
    use super::catalog_for_task;

    #[test]
    fn controller_dispatch_catalog_is_restricted_to_the_pinned_explore_profile() {
        let profile = |id: &str| agent_controller_core::AgentProfile { unready_reason: None,
            id: id.into(), version: 1, ready: true, capabilities: vec!["explore".into()], allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 1, escalation_depth: 0, advisor_consultations_per_attempt: 0,
            process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 30, max_model_limit_wait_seconds: 3600,
        };
        let runtime = |id: &str| agent_controller_core::ProfileRuntime {
            profile_id: id.into(), profile_version: 1, role: agent_controller_core::ProfileRole::Explore,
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
            {"name": "AGENT_WORKER_WORKSPACE", "value": "/workspace"},
            {"name": "AGENT_WORKER_MODEL_URL", "value": worker_config.model_url},
            {"name": "AGENT_WORKER_MODEL_ID", "value": worker_config.model_id},
            {"name": "AGENT_WORKER_MODEL_TOOL_CALL_MODE", "value": worker_config.model_tool_call_mode},
            {"name": "AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS", "value": worker_config.model_request_timeout_seconds.to_string()},
            {"name": "AGENT_WORKER_SKILLS", "value": worker_config.skills},
            {"name": "AGENT_WORKER_STAGE_SKILLSETS", "value": worker_config.stage_skillsets},
            {"name": "AGENT_WORKER_HISTORY_MAX_CHARS", "value": worker_config.history_max_chars.map(|n| n.to_string())},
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
            {"name": "AGENT_WORKER_ALLOWED_COMMANDS", "value": worker_config.allowed_commands},
            {
                "name": "AGENT_WORKER_COMMAND_TIMEOUT_SECONDS",
                "value": worker_config.command_timeout_seconds
            },
            {"name": "AGENT_WORKER_TLS_INSECURE", "value": worker_config.tls_insecure}
        ]);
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
    // An unset optional variable is left out, so the worker's own default applies.
    body.data["spec"]["template"]["spec"]["containers"][0]["env"]
        .as_array_mut()
        .expect("managed Job environment is an array")
        .retain(|entry| !(entry["value"].is_null() && matches!(entry["name"].as_str(), Some("AGENT_WORKER_VALIDATION_IMAGE" | "AGENT_WORKER_EVIDENCE_TEST_COMMAND" | "AGENT_WORKER_PROCESS"))));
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

    /// The plaintext of the deployment's key, for one live run. The platform
    /// records each issue with the run; the value is not logged here, and an
    /// error carries the status only.
    pub async fn model_credential(&self, repo_id: &str, run_id: &str, deployment_id: &str, deployment_version: i32) -> anyhow::Result<String> {
        self.credential(repo_id, run_id, deployment_id, deployment_version, None).await
    }

    /// REQ-ACI-016: the key of the advisor deployment the run's profile names, issued like the run's own.
    pub async fn advisor_credential(&self, repo_id: &str, run_id: &str, deployment_id: &str, deployment_version: i32) -> anyhow::Result<String> {
        self.credential(repo_id, run_id, deployment_id, deployment_version, Some("advisor")).await
    }

    async fn credential(&self, repo_id: &str, run_id: &str, deployment_id: &str, deployment_version: i32, role: Option<&str>) -> anyhow::Result<String> {
        let mut body = serde_json::json!({"deployment_id": deployment_id, "deployment_version": deployment_version});
        if let Some(role) = role {
            body["role"] = role.into();
        }
        let response = self
            .http
            .post(format!("{}/repos/{repo_id}/agent-runs/{run_id}/model-credential", self.base_url))
            .basic_auth("git", Some(&self.bearer_token))
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("platform refused the model credential for deployment {deployment_id}: HTTP {status}");
        }
        let body: serde_json::Value = response.json().await?;
        body.get("value").and_then(serde_json::Value::as_str).map(str::to_owned).ok_or_else(|| anyhow::anyhow!("platform model credential response has no value"))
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
            .send().aw…32338 tokens truncated…ve", "dep-a", 3).await.unwrap(), "sk-fetched");
        let request = seen.lock().unwrap()[0].clone();
        let lowered = request.to_lowercase();
        assert!(lowered.contains("authorization: basic") && request.contains(r#"{"deployment_id":"dep-a","deployment_version":3}"#), "{request}");
        let error = client.model_credential("r1", "ended", "dep-a", 3).await.unwrap_err().to_string();
        assert!(error.contains("409") && error.contains("dep-a"), "{error}");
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
    fn the_run_secret_carries_the_model_key_only_for_a_platform_held_key() {
        let plain = managed_run_secret("agent-managed-run-r", "r", "grant", None, None);
        assert_eq!(plain["stringData"], serde_json::json!({"token": "grant"}), "a cluster-held key adds nothing");
        let held = managed_run_secret("agent-managed-run-r", "r", "grant", Some("sk-1"), None);
        assert_eq!(held["stringData"], serde_json::json!({"token": "grant", "model_api_key": "sk-1"}));
        assert_eq!(held["immutable"], true);
        // The cleanup selects the Secret by this label; the key must go with it.
        assert_eq!(held["metadata"]["labels"]["platform.example/managed-run"], "r");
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
    fn explore_role_puts_explore_mode_in_the_job_env() {
        use agent_controller_core::ProfileRole;
        assert_eq!(worker_mode_for(ProfileRole::Explore), "explore");
        assert_eq!(worker_mode_for(ProfileRole::Coding), "coding");
    }

    fn recovery_worker_config(recovery: &ResumedAgentRun) -> ManagedWorkerConfig {
        ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(),
            repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: recovery.workspace.branch.clone(),
            model_url: "https://model.internal/v1".into(),
            model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(),
            model_secret_key: "api_key".into(),
            task_prompt: recovery.task_prompt.clone(),
            check_command: "cargo test".into(),
            allowed_commands: "cargo,git".into(),
            command_timeout_seconds: "300".into(),
            tls_insecure: "false".into(),
            model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180,
            worker_mode: "coding".into(),
            skills: None,
            stage_skillsets: None,
            history_max_chars: None,
            process: None, advisor: None,
            validation_image: None,
            evidence_test_command: None,
            deployment_trace: None,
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
            deadline_seconds: 60, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 1, process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800,
        }
    }

    fn test_job_spec() -> agent_controller_core::ManagedJobSpec {
        agent_controller_core::ManagedJobSpec {
            name: "managed-job".into(), operation_key: "managed:repo:task".into(), image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), runtime_class: None, cpu_limit: "100m".into(), memory_limit: "256Mi".into(), deadline_seconds: 60,
        }
    }

    fn test_worker_config() -> ManagedWorkerConfig {
        ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(), repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: "master".into(), model_url: "https://model.internal/v1".into(), model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(), model_secret_key: "api_key".into(), task_prompt: "Implement the task".into(),
            check_command: "cargo test".into(), allowed_commands: "cargo,git".into(), command_timeout_seconds: "300".into(),
            tls_insecure: "false".into(), model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180, worker_mode: "coding".into(), skills: None,
            stage_skillsets: None,
            history_max_chars: None, process: None, advisor: None, validation_image: None, evidence_test_command: None, deployment_trace: None,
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
                repo_id: "r".into(), organization_id: None, role: agent_controller_core::ProfileRole::Explore,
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
    /// the executor's, and the run Secret holds both keys side by side, so no one key stands for two models.
    #[test]
    fn the_job_gets_the_advisors_own_key_beside_the_executors() {
        let mut config = test_worker_config();
        config.advisor = Some(AdvisorSettings { deployment_catalog_entity_id: "advisor-deployment-id".into(), model_url: "https://strong.internal/v1".into(), model_id: "strong-model".into(), secret_name: "agent-managed-run-1".into(), secret_key: ADVISOR_KEY_IN_RUN_SECRET.into(), request_timeout_seconds: 180 });
        let spec = test_job_spec();
        let manifest = serde_json::to_value(job_manifest_for_run(&spec, "agent-managed-run-1", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
        let named = |name: &str| env.iter().find(|entry| entry["name"] == name).cloned();
        assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_URL").unwrap()["value"], "https://strong.internal/v1");
        assert_eq!(named("AGENT_WORKER_ADVISOR_DEPLOYMENT_ID").unwrap()["value"], "advisor-deployment-id");
        assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_ID").unwrap()["value"], "strong-model");
        let advisor_key = named("AGENT_WORKER_ADVISOR_API_KEY").unwrap()["valueFrom"]["secretKeyRef"].clone();
        let executor_key = named("AGENT_WORKER_MODEL_API_KEY").unwrap()["valueFrom"]["secretKeyRef"].clone();
        assert_eq!(advisor_key["key"], "advisor_api_key");
        assert_ne!(advisor_key, executor_key, "the advisor never reads the executor's key");
        assert!(!serde_json::to_string(&manifest).unwrap().contains("grant"), "no grant value in the manifest");

        let secret = managed_run_secret("agent-managed-run-1", "run-1", "GRANT", Some("sk-exec"), Some("sk-advisor"));
        assert_eq!(secret["stringData"], serde_json::json!({"token": "GRANT", "model_api_key": "sk-exec", "advisor_api_key": "sk-advisor"}));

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
        assert_eq!((platform.secret_name.as_str(), platform.secret_key.as_str()), ("agent-managed-run-1", "advisor_api_key"));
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
    }

    /// REQ-ACI-016: the advisor's key is asked of the platform as the advisor's, not as the run's own.
    #[tokio::test]
    async fn the_advisors_key_is_asked_for_by_role() {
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
                let body = r#"{"name":"k","version":1,"value":"sk-advisor"}"#;
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        let client = PlatformTaskClient::new(&base, "pat").unwrap();
        assert_eq!(client.advisor_credential("r", "run", "strong", 2).await.unwrap(), "sk-advisor");
        client.model_credential("r", "run", "dep", 1).await.unwrap();
        let sent: Vec<serde_json::Value> = bodies.lock().unwrap().iter().map(|b| serde_json::from_str(b).unwrap()).collect();
        assert_eq!(sent[0], serde_json::json!({"deployment_id": "strong", "deployment_version": 2, "role": "advisor"}));
        assert!(sent[1].get("role").is_none(), "the run's own key is asked for without a role: {}", sent[1]);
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
            process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800,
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
            deadline_seconds: 60,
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
            deadline_seconds: 60,
        };
        let worker_config = ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(),
            repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: "master".into(),
            model_url: "https://model.internal/v1".into(),
            model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(),
            model_secret_key: "api_key".into(),
            task_prompt: "Implement the task".into(),
            check_command: "cargo test".into(),
            allowed_commands: "cargo,git".into(),
            command_timeout_seconds: "300".into(),
            tls_insecure: "false".into(),
            model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180,
            worker_mode: "coding".into(),
            skills: None,
            stage_skillsets: Some(serde_json::json!([{
                "entity_id": "skillset-1", "skillset": "stage-brief", "version": 2,
                "content_hash": "sha256", "content": {"notes": "pinned notes"}
            }]).to_string()),
            history_max_chars: None,
            process: None, advisor: None,
            validation_image: None,
            evidence_test_command: None,
            deployment_trace: None,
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
        assert!(env.iter().any(|entry| entry["name"] == "AGENT_WORKER_STAGE_SKILLSETS" && entry["value"].as_str().unwrap().contains("pinned notes")));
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
            deadline_seconds: 60,
        };
        let worker_config = ManagedWorkerConfig {
            platform_url: "https://platform.internal:8080".into(),
            repository_url: "https://platform.internal:8080/repos/repo-1.git".into(),
            base_ref: "master".into(),
            model_url: "https://model.internal/v1".into(),
            model_id: "internal-model".into(),
            model_secret_name: "model-credentials".into(),
            model_secret_key: "api_key".into(),
            task_prompt: "Explain the task".into(),
            check_command: "cargo test".into(),
            allowed_commands: "cargo,git".into(),
            command_timeout_seconds: "300".into(),
            tls_insecure: "false".into(),
            model_tool_call_mode: "standard".into(), model_request_timeout_seconds: 180,
            worker_mode: "explore".into(),
            skills: Some(r#"{"max_chars":4000,"form":"json-call","tools":["mcp__get_diff"]}"#.into()),
            stage_skillsets: None,
            history_max_chars: None,
            process: None, advisor: None,
            validation_image: Some("registry.internal/validation:1".into()),
            evidence_test_command: Some("cargo test -p {package} {name} -- --exact".into()),
            deployment_trace: Some("qwen-explorer@1".into()),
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
            deadline_seconds: 60,
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        deployment.skills = Some(agent_controller_core::SkillProfile { max_chars: 4000, form: agent_controller_core::SkillForm::JsonCall, tools: None, notes: Some("For requirements use the requirement search.".into()) });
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
            deadline_seconds: 60,
        };
        let env_names = |deployment: &agent_controller_core::ModelDeployment| {
            let config = ManagedWorkerConfig::for_deployment_with("https://p", Some("do it"), deployment, &stale_env).unwrap();
            let manifest = serde_json::to_value(job_manifest_for_run(&spec, "s", "repo-1", "run-1", "task-1", "change-1", &config)).unwrap();
            manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().clone()
        };
        let mut deployment = deployment_for_test("ollama-json-content-v1");
        assert!(!env_names(&deployment).iter().any(|e| e["name"] == "AGENT_WORKER_HISTORY_MAX_CHARS"), "no profile, no variable");
        deployment.history = Some(agent_controller_core::HistoryProfile { max_chars: 6000 });
        let env = env_names(&deployment);
        let entry = env.iter().find(|e| e["name"] == "AGENT_WORKER_HISTORY_MAX_CHARS").expect("the budget must reach the Job");
        assert_eq!(entry["value"], "6000");
    }

    /// REQ-ACI-018: the Job carries the process its profile names -- the catalog's document, not the
    /// worker's built-in one -- and the built-in default for a profile that names none; a role that walks
    /// no process gets no variable. The worker reads exactly what the controller resolved.
    #[test]
    fn a_coding_job_gets_the_process_its_profile_names() {
        use agent_controller_core::{ProcessDefinition, ProcessStage, ProcessStageKind::{Model, Platform}, ProfileRole};
        let stage = |name: &str, kind| ProcessStage { name: name.into(), kind, skills: Vec::new(), tools: Vec::new(), variants: Default::default(), notes: Default::default() };
        let weak_cycle = ProcessDefinition { id: "weak-model-cycle".into(), version: 3, stages: vec![stage("locate", Platform), stage("second-look", Model), stage("edit", Model)] };
        let profile = |process_ref: Option<&str>| agent_controller_core::AgentProfile { unready_reason: None,
            id: "coding".into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 0, process_ref: process_ref.map(str::to_owned), advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800,
        };
        let catalog = agent_controller_core::DispatchCatalog { processes: vec![weak_cycle.clone()], ..Default::default() };
        let spec = agent_controller_core::ManagedJobSpec {
            name: "managed-job-process".into(), operation_key: "managed:repo:process".into(), image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), runtime_class: None, cpu_limit: "100m".into(), memory_limit: "256Mi".into(), deadline_seconds: 60,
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
        let stage = |name: &str, kind| ProcessStage { name: name.into(), kind, skills: Vec::new(), tools: Vec::new(), variants: Default::default(), notes: Default::default() };
        let version = |version, stages| ProcessDefinition { id: "weak-model-cycle".into(), version, stages };
        let first = version(1, vec![stage("locate", Platform), stage("edit", Model)]);
        let second = version(2, vec![stage("locate", Platform), stage("second-look", Model), stage("edit", Model)]);
        let profile = agent_controller_core::AgentProfile { unready_reason: None,
            id: "coding".into(), version: 1, ready: true, capabilities: Vec::new(), allowed_tools: Vec::new(),
            isolation: agent_controller_core::IsolationClass::Standard, image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(), cpu_limit: "100m".into(), memory_limit: "256Mi".into(),
            deadline_seconds: 60, max_attempts: 3, escalation_depth: 0, advisor_consultations_per_attempt: 0, process_ref: Some("weak-model-cycle".into()), advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800,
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
            deadline_seconds: 60,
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
                process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800,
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
                process_ref: None, advisor_deployment: None, provider_retry_delay_seconds: 300, max_model_limit_wait_seconds: 172_800,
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
                history: None,
             request_timeout_seconds: None, }],
            runtimes: vec![agent_controller_core::ProfileRuntime {
                profile_id: "rust".into(),
                profile_version: 3,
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
        let selection = persisted_profile_selection(&catalog, &intent).unwrap();
        assert_eq!(selection.profile.id, "rust");
        assert_eq!(selection.profile.version, 3);
        assert_eq!(selection.deployment.model_id, "model");
        assert_eq!(selection.deployment.credential_ref.name, "model-credentials");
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

    /// A Kubernetes API stand-in: Secrets and Jobs of one namespace, kept in memory, every request recorded as (method, path, body).
    /// A Job is refused with 422 when `reject_jobs` is set.
    struct FakeCluster {
        requests: std::sync::Mutex<Vec<(String, String, serde_json::Value)>>,
        secrets: std::sync::Mutex<std::collections::BTreeMap<String, serde_json::Value>>,
        reject_jobs: bool,
    }

    async fn fake_cluster(reject_jobs: bool) -> (KubernetesJobClient, std::sync::Arc<FakeCluster>) {
        use axum::{body::Bytes, http::{Method, Uri}};
        let cluster = std::sync::Arc::new(FakeCluster { requests: Default::default(), secrets: Default::default(), reject_jobs });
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
                return if cluster.reject_jobs { status(422, "Invalid") } else { (StatusCode::CREATED, axum::Json(body)) };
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
        (KubernetesJobClient { jobs: api("batch", "Job"), secrets: api("", "Secret"), namespace: "ns".into() }, cluster)
    }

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

        submit_managed_once(&adapter, "retry:parent:2", || async {
            submits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(submits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// REQ-STS-003: an open task without an intent goes through the same selection as the event that opened it. With no profile
    /// to take it the reason is recorded, nothing is reserved, and the task stays offered. A task `plan_for` would not plan (no tag,
    /// no plan behind it) is not touched.
    #[tokio::test]
    async fn an_open_task_without_an_intent_is_dispatched_like_its_event_and_waits_with_a_reason() {
        let (base, seen) = recording_platform(vec![(
            "GET /managed-job-intents/undispatched-tasks",
            "200 OK",
            r#"[{"task_id":"t1","repo_id":"r","skill_tags":["coding"],"coding_ready":false},
                {"task_id":"t2","repo_id":"r","skill_tags":[],"coding_ready":false},
                {"task_id":"t3","repo_id":"r","skill_tags":[],"coding_ready":true}]"#,
        ), ("POST /repos/r/tasks/t1/dispatch-evaluation", "200 OK", "{}"), ("POST /repos/r/tasks/t3/dispatch-evaluation", "200 OK", "{}")]).await;
        let client = PlatformTaskClient::new(&base, "token").unwrap();
        let metrics = ControllerMetrics::default();
        metrics.catalog.seed_env(Some(agent_controller_core::DispatchCatalog::default()));
        let managed = agent_controller_core::ControllerConfig { enabled: true, mode: agent_controller_core::DispatchMode::Managed };

        let dispatched = dispatch_undispatched_tasks(&client, &metrics, &managed).await.unwrap();

        let seen = seen.lock().unwrap().clone();
        assert!(seen.contains(&"POST /repos/r/tasks/t1/dispatch-evaluation".to_owned()), "the tagged task is selected: {seen:?}");
        assert!(seen.contains(&"POST /repos/r/tasks/t3/dispatch-evaluation".to_owned()), "the planned task is selected: {seen:?}");
        assert!(!seen.iter().any(|request| request.contains("/t2")), "a task with neither tag nor plan is not touched: {seen:?}");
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
}
