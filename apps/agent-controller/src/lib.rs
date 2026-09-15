//! Runtime boundary for the optional managed-agent controller process.

mod external_http;
pub use external_http::{ExternalHttpAdapter, ExternalHttpFault, ExternalHttpResponse, ExternalHttpSubmission};

use agent_controller_core::ControllerConfig;
use futures_util::StreamExt;
use kube::api::{Api, ApiResource, DeleteParams, DynamicObject, ListParams, PostParams};
use kube::{Client, ResourceExt};
use rdbroker::ClientConfig;
use rdbroker::consumer::{Consumer, StreamConsumer};
use rdbroker::message::Message;
use serde::Deserialize;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Configuration loaded by the controller process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeConfig {
    pub controller: ControllerConfig,
    pub reconcile_interval: Duration,
    pub intent_dir: PathBuf,
    pub profile_catalog: Option<agent_controller_core::ProfileCatalog>,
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
    state: AtomicU64,
    events: AtomicU64,
    plans: AtomicU64,
    claims: AtomicU64,
    blocked: AtomicU64,
    redeliveries: AtomicU64,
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

#[derive(Debug, Serialize, Deserialize)]
struct JobIntent {
    operation_key: String,
    task_id: String,
    repo_id: String,
    state: IntentState,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
enum IntentState {
    PendingClaim,
    Claimed,
}

/// Small durable ledger written before the platform claim. The operation key
/// is stable across Kafka redelivery and controller restarts; this is the
/// boundary later used to reconcile a Kubernetes Job without blind creation.
#[derive(Clone, Debug)]
struct IntentStore {
    dir: PathBuf,
}

impl IntentStore {
    fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path_for(&self, operation_key: &str) -> PathBuf {
        self.dir
            .join(format!("{}.json", operation_key.replace(':', "_")))
    }

    fn write_atomic(&self, path: &PathBuf, intent: &JobIntent) -> anyhow::Result<()> {
        let temp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        std::fs::write(&temp, serde_json::to_vec(intent)?)?;
        std::fs::rename(temp, path)?;
        Ok(())
    }

    fn reserve(
        &self,
        plan: &agent_controller_core::DispatchPlan,
        task_is_open: bool,
    ) -> anyhow::Result<Option<JobIntent>> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.path_for(&plan.operation_key);
        if let Ok(bytes) = std::fs::read(&path) {
            let intent: JobIntent = serde_json::from_slice(&bytes)?;
            if intent.state == IntentState::Claimed && task_is_open {
                // A released task is a new attempt even though its task id is
                // stable. Redelivery while in_progress remains suppressed.
                let intent = JobIntent {
                    operation_key: plan.operation_key.clone(),
                    task_id: plan.task_id.clone(),
                    repo_id: plan.repo_id.clone(),
                    state: IntentState::PendingClaim,
                };
                self.write_atomic(&path, &intent)?;
                return Ok(Some(intent));
            }
            return Ok((intent.state == IntentState::PendingClaim).then_some(intent));
        }
        let intent = JobIntent {
            operation_key: plan.operation_key.clone(),
            task_id: plan.task_id.clone(),
            repo_id: plan.repo_id.clone(),
            state: IntentState::PendingClaim,
        };
        self.write_atomic(&path, &intent)?;
        Ok(Some(intent))
    }

    fn mark_claimed(&self, operation_key: &str) -> anyhow::Result<()> {
        let path = self.path_for(operation_key);
        let mut intent: JobIntent = serde_json::from_slice(&std::fs::read(&path)?)?;
        intent.state = IntentState::Claimed;
        self.write_atomic(&path, &intent)?;
        Ok(())
    }
}

/// The only queue mutation a controller may request. The server remains the
/// owner of the atomic CAS and returns conflict when another worker won.
#[derive(Clone, Debug)]
pub struct PlatformTaskClient {
    http: reqwest::Client,
    base_url: String,
    bearer_token: String,
}

#[derive(Debug, Deserialize)]
pub struct ClaimedTask {
    pub id: String,
    pub status: String,
    pub claimed_by: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreatedAgentRun {
    pub id: String,
    pub status: String,
    pub grant_id: Option<String>,
}

/// Kubernetes transport for the already-built, policy-derived Job spec.
/// Profile selection and reconciliation remain in `agent-controller-core`;
/// this adapter only talks to the cluster and never invents a fallback.
#[derive(Clone, Debug)]
pub struct KubernetesJobClient {
    jobs: Api<DynamicObject>,
    namespace: String,
}

impl KubernetesJobClient {
    pub async fn in_cluster(namespace: impl Into<String>) -> anyhow::Result<Self> {
        let namespace = namespace.into();
        let client = Client::try_default().await?;
        let resource =
            ApiResource::from_gvk(&kube::core::GroupVersionKind::gvk("batch", "v1", "Job"));
        let jobs = Api::namespaced_with(client, &namespace, &resource);
        Ok(Self { jobs, namespace })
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

    /// Creates only after the caller has reconciled the observed set. The
    /// operation-key label is also the server-side lookup boundary on restart.
    pub async fn create(&self, spec: &agent_controller_core::ManagedJobSpec) -> anyhow::Result<()> {
        let body = job_manifest(spec);
        self.jobs.create(&PostParams::default(), &body).await?;
        tracing::info!(namespace = %self.namespace, job = %spec.name, operation_key = %spec.operation_key, "managed Kubernetes Job created");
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
        if let agent_controller_core::ReconcileAction::Create(job) = &action {
            self.create(job).await?;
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
}

fn label_value(operation_key: &str) -> String {
    operation_key.replace([':', '/'], "-")
}

fn job_manifest(spec: &agent_controller_core::ManagedJobSpec) -> DynamicObject {
    let mut pod_spec = serde_json::json!({
        "restartPolicy": "Never",
        "serviceAccountName": spec.service_account,
        "automountServiceAccountToken": false,
        "securityContext": {"runAsNonRoot": true},
        "volumes": [{"name": "workspace", "emptyDir": {}}],
        "containers": [{
            "name": "agent",
            "image": spec.image_digest,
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
    serde_json::from_value(serde_json::json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {"name": spec.name, "labels": {
            "app.kubernetes.io/name": "managed-agent",
            "platform.example/operation-key": label_value(&spec.operation_key),
        }},
        "spec": {
            "parallelism": 1,
            "completions": 1,
            "backoffLimit": 0,
            "activeDeadlineSeconds": spec.deadline_seconds,
            "template": {"metadata": {"labels": {"app.kubernetes.io/name": "managed-agent"}}, "spec": pod_spec}
        }
    })).expect("job manifest is constructed from a valid typed spec")
}

fn observed_job(job: DynamicObject) -> anyhow::Result<agent_controller_core::ObservedJob> {
    let operation_key = job
        .labels()
        .get("platform.example/operation-key")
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
        if !status.is_success() {
            anyhow::bail!("platform claim returned HTTP {status}");
        }
        Ok(response.json().await?)
    }

    pub async fn task_status(&self, repo_id: &str, task_id: &str) -> anyhow::Result<String> {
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
        Ok(response.json::<ClaimedTask>().await?.status)
    }

    /// Uses the existing platform Agent Run endpoint. The platform, not the
    /// controller, remains responsible for policy evaluation and grant issue.
    pub async fn create_agent_run(
        &self,
        repo_id: &str,
        task_id: &str,
        profile_id: &str,
        profile_version: u32,
    ) -> anyhow::Result<CreatedAgentRun> {
        let url = format!("{}/repos/{repo_id}/agent-runs", self.base_url);
        let response = self
            .http
            .post(url)
            .basic_auth("git", Some(&self.bearer_token))
            .json(&serde_json::json!({
                "harness": "managed",
                "agent_task_id": task_id,
                "provider": profile_id,
                "model_id": format!("profile-version-{profile_version}"),
            }))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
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
    ) -> anyhow::Result<(CreatedAgentRun, ClaimedTask)> {
        let run = self
            .create_agent_run(repo_id, task_id, profile_id, profile_version)
            .await?;
        match self.claim_task(repo_id, task_id).await {
            Ok(task) => Ok((run, task)),
            Err(claim_error) => {
                if let Err(cancel_error) = self.cancel_agent_run(repo_id, &run.id).await {
                    tracing::error!(run_id = %run.id, %cancel_error, "failed to compensate Agent Run after claim race");
                }
                Err(claim_error)
            }
        }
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
            .map(|payload| agent_controller_core::ProfileCatalog::from_json(payload.as_bytes()))
            .transpose()
            .map_err(|_| ConfigError::InvalidProfileCatalog)?;
        if controller.enabled
            && matches!(
                controller.mode,
                agent_controller_core::DispatchMode::Managed
                    | agent_controller_core::DispatchMode::Mixed
            )
            && profile_catalog.is_none()
        {
            return Err(ConfigError::MissingProfileCatalog);
        }
        Ok(Self {
            controller,
            reconcile_interval: Duration::from_secs(seconds),
            intent_dir: std::env::var_os("APP_AGENT_CONTROLLER_INTENT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/var/lib/agent-controller/intents")),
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
    consumer.subscribe(&["task-status-changed"])?;
    let mut messages = consumer.stream();
    let task_client = PlatformTaskClient::from_env();
    let intent_store = IntentStore::new(config.intent_dir);
    let metrics = ControllerMetrics::default();
    metrics.set_state(ControllerState::Idle);
    let mut reconcile_tick = tokio::time::interval(config.reconcile_interval);
    reconcile_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    reconcile_tick.tick().await;
    tracing::info!(
        brokers,
        "agent controller subscribed to task-status-changed"
    );
    loop {
        tokio::select! {
            _ = reconcile_tick.tick() => {
                metrics.set_state(ControllerState::Idle);
                tracing::debug!(snapshot = ?metrics.snapshot(), "bounded controller reconciliation tick");
            }
            result = tokio::signal::ctrl_c() => {
                result?;
                tracing::info!(?metrics, snapshot = ?metrics.snapshot(), "agent controller metrics at shutdown");
                return Ok(());
            }
            message = messages.next() => {
                let Some(message) = message else { return Ok(()) };
                let message = message?;
                metrics.set_state(ControllerState::Running);
                metrics.event();
                let Some(payload) = message.payload() else { continue };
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
                        let Some(catalog) = &config.profile_catalog else {
                            tracing::warn!(task_id = %plan.task_id, "managed dispatch blocked: profile catalog is not configured");
                            continue;
                        };
                        let requirements = agent_controller_core::TaskRequirements {
                            required_capabilities: plan.skill_tags.clone(),
                            optional_capabilities: Vec::new(),
                            minimum_isolation: agent_controller_core::IsolationClass::Standard,
                        };
                        let selection = match catalog.select(&requirements) {
                            Ok(selection) => selection,
                            Err(error) => {
                                metrics.set_state(ControllerState::Waiting);
                                metrics.blocked();
                                tracing::warn!(task_id = %plan.task_id, ?error, "managed dispatch blocked: no eligible profile");
                                continue;
                            }
                        };
                        tracing::info!(task_id = %plan.task_id, profile = %selection.profile.id, profile_version = selection.profile.version, excluded = ?selection.excluded, "managed profile selected");
                        let task_is_open = match client.task_status(&plan.repo_id, &plan.task_id).await {
                            Ok(status) => status == "open",
                            Err(error) => {
                                metrics.set_state(ControllerState::Waiting);
                                metrics.blocked();
                                tracing::warn!(task_id = %plan.task_id, %error, "managed dispatch blocked: task status unavailable");
                                continue;
                            }
                        };
                        let Some(_) = intent_store.reserve(&plan, task_is_open)? else {
                            metrics.set_state(ControllerState::Waiting);
                            metrics.redelivery();
                            tracing::debug!(operation_key = %plan.operation_key, "managed intent already claimed; ignoring redelivery");
                            continue;
                        };
                        match client
                            .prepare_managed_run(
                                &plan.repo_id,
                                &plan.task_id,
                                &selection.profile.id,
                                selection.profile.version,
                            )
                            .await
                        {
                            Ok(task) => {
                                metrics.claim();
                                intent_store.mark_claimed(&plan.operation_key)?;
                                let (run, task) = task;
                                tracing::info!(task_id = %task.id, run_id = %run.id, operation_key = %plan.operation_key, status = %task.status, claimed_by = ?task.claimed_by, "managed controller created run and claimed task");
                            }
                            Err(error) => tracing::warn!(task_id = %plan.task_id, %error, "managed controller could not claim task"),
                        }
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
    use super::*;
    use agent_controller_core::{DispatchDecision, DispatchMode};

    #[test]
    fn default_environment_is_safe_for_server_deployments() {
        let config = RuntimeConfig {
            controller: ControllerConfig::default(),
            reconcile_interval: Duration::from_secs(30),
            intent_dir: PathBuf::from("/tmp/agent-controller-test-intents"),
            profile_catalog: None,
        };
        assert!(!config.controller.enabled);
        assert_eq!(config.controller.mode, DispatchMode::External);
        assert_eq!(config.controller.decision(), DispatchDecision::Disabled);
    }

    #[test]
    fn job_manifest_contains_isolation_and_resource_guards() {
        let profile = agent_controller_core::AgentProfile {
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
        assert_eq!(pod["containers"][0]["resources"]["requests"]["cpu"], "1");
        assert_eq!(
            pod["containers"][0]["resources"]["limits"]["memory"],
            "512Mi"
        );
    }

    #[test]
    fn intent_ledger_allows_a_new_attempt_after_release() {
        let dir =
            std::env::temp_dir().join(format!("agent-controller-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = IntentStore::new(dir.clone());
        let plan = agent_controller_core::ControllerConfig {
            enabled: true,
            mode: agent_controller_core::DispatchMode::Managed,
        }
        .plan_for(agent_controller_core::TaskStatusEvent {
            task_id: "task-1".into(),
            repo_id: "repo-1".into(),
            old_status: "blocked".into(),
            new_status: "open".into(),
            skill_tags: Vec::new(),
        })
        .unwrap();
        assert!(store.reserve(&plan, true).unwrap().is_some());
        store.mark_claimed(&plan.operation_key).unwrap();
        assert!(store.reserve(&plan, false).unwrap().is_none());
        assert!(store.reserve(&plan, true).unwrap().is_some());
        let _ = std::fs::remove_dir_all(dir);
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
}
