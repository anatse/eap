//! Jenkins implementation of the controller's `AgentExecutionAdapter`
//! (`ai-product-lifecycle-workbench` task 4.7, design D8-D12).
//!
//! Decision 2026-10-07 (design.md, recorded against this task): the per-run
//! secret (grant token, model/advisor API keys) reaches the Jenkins-launched
//! harness through a Jenkins Credential the controller provisions for that
//! one run -- a Secret Text whose id is derived from the operation key, with
//! the same create/observe/delete lifecycle as the Kubernetes path's per-run
//! Secret -- never as a plain build parameter (D10 explicitly forbids that).
//! The job reads it through `withCredentials`, which Jenkins masks in its
//! console log. Provisioning reuses the exact Jenkins Credentials REST calls
//! `scripts/setup-jenkins-demo.sh` already uses against a real Jenkins.
//!
//! Dedup/recovery: Jenkins has no equivalent of a Kubernetes label selector.
//! `lookup` scans both the build queue (a submit whose response never
//! arrived may still be sitting there, not yet a build) and the job's build
//! history for the `PLATFORM_IDEMPOTENCY_KEY` parameter -- the only durable,
//! idempotency-scoped handle Jenkins gives back. `submit`/`submit_recovery`
//! call `lookup` before provisioning anything, mirroring
//! `KubernetesJobClient::create_managed`'s own "list before create" guard.
//!
//! Known gap, called out rather than silently assumed: unlike Kubernetes Job
//! creation (which the apiserver itself rejects with 409 on a second,
//! truly-concurrent create for the same name), Jenkins gives no atomic
//! create-if-absent for a build. The lookup-before-create check here closes
//! the lost-response/restart window this task proves, but does not by
//! itself make two genuinely concurrent `submit` calls for the same
//! operation key safe; that case is prevented upstream by the controller's
//! own task-claim exclusivity, not by this adapter.

use super::{
    worker_mode_for, AgentExecutionAdapter, AgentExecutionCancellation, AgentExecutionReference,
    ManagedCreateRequest, ManagedWorkerConfig, PlatformTaskClient, ResumedAgentRun,
};
use agent_controller_core::{JobPhase, ManagedJobSpec, ModelDeployment, ObservedJob};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use std::collections::BTreeMap;

const IDEMPOTENCY_PARAMETER: &str = "PLATFORM_IDEMPOTENCY_KEY";
const CREDENTIAL_PARAMETER: &str = "PLATFORM_CREDENTIAL_ID";

#[derive(Clone)]
pub struct JenkinsAgentExecutionAdapter {
    client: Client,
    base_url: String,
    job: String,
    auth: Option<(String, String)>,
}

impl JenkinsAgentExecutionAdapter {
    pub fn new(
        client: Client,
        base_url: String,
        job: String,
        auth: Option<(String, String)>,
    ) -> anyhow::Result<Self> {
        if base_url.trim().is_empty() || job.trim().is_empty() {
            anyhow::bail!("Jenkins agent execution adapter requires a base URL and a job");
        }
        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_owned(),
            job,
            auth,
        })
    }

    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth {
            Some((user, pass)) => request.basic_auth(user, Some(pass)),
            None => request,
        }
    }

    /// Jenkins credential ids are restricted to a narrower character set than
    /// an operation key (which carries `:`); this is a one-way, collision-safe
    /// enough mapping for a single controller's own run identifiers, not a
    /// general-purpose escape.
    fn credential_id(operation_key: &str) -> String {
        let sanitized: String = operation_key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' })
            .collect();
        format!("agent-run-{sanitized}")
    }

    fn url(&self, segments: &[&str]) -> anyhow::Result<Url> {
        let mut url = Url::parse(&self.base_url)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("Jenkins base URL cannot be a base"))?
            .extend(segments);
        Ok(url)
    }

    fn job_build_url(&self, suffix: &str) -> anyhow::Result<Url> {
        let mut segments: Vec<&str> = vec!["job", &self.job];
        segments.extend(suffix.split('/').filter(|segment| !segment.is_empty()));
        self.url(&segments)
    }

    async fn create_credential(&self, id: &str, secret: &str) -> anyhow::Result<()> {
        let xml = format!(
            "<org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl>\
<scope>GLOBAL</scope><id>{}</id>\
<description>agent-execution run secret (ai-product-lifecycle-workbench 4.7)</description>\
<secret>{}</secret>\
</org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl>",
            xml_escape(id),
            xml_escape(secret),
        );
        let url = self.url(&["credentials", "store", "system", "domain", "_", "createCredentials"])?;
        let response = self
            .authorize(
                self.client
                    .post(url)
                    .header(reqwest::header::CONTENT_TYPE, "application/xml")
                    .body(xml),
            )
            .send()
            .await?;
        if !response.status().is_success() {
            anyhow::bail!("Jenkins credential creation for {id} returned {}", response.status());
        }
        Ok(())
    }

    /// Best-effort: a failed cleanup leaves one unused credential behind, not
    /// a correctness problem for dedup/observation, so this never fails the
    /// caller.
    async fn delete_credential(&self, id: &str) {
        let url = match self.url(&["credentials", "store", "system", "domain", "_", "credential", id, "doDelete"]) {
            Ok(url) => url,
            Err(_) => return,
        };
        if let Err(error) = self.authorize(self.client.post(url)).send().await {
            tracing::warn!(id, %error, "Jenkins run credential cleanup failed (best-effort)");
        }
    }

    async fn trigger(&self, params: &BTreeMap<String, String>) -> anyhow::Result<()> {
        let url = self.job_build_url("buildWithParameters")?;
        let response = self.authorize(self.client.post(url).form(params)).send().await?;
        if !response.status().is_success() {
            anyhow::bail!("Jenkins trigger for job {} returned {}", self.job, response.status());
        }
        Ok(())
    }

    async fn queue_items(&self) -> anyhow::Result<Vec<QueueItem>> {
        let url = self.url(&["queue", "api", "json"])?;
        let response = self.authorize(self.client.get(url)).send().await?;
        let body: QueueResponse = response
            .json()
            .await
            .map_err(|error| anyhow::anyhow!("invalid Jenkins queue response: {error}"))?;
        Ok(body.items)
    }

    async fn builds(&self) -> anyhow::Result<Vec<Build>> {
        let url = self.job_build_url("api/json")?;
        let response = self
            .authorize(self.client.get(url).query(&[(
                "tree",
                "builds[number,url,building,result,actions[parameters[name,value]]]",
            )]))
            .send()
            .await?;
        let body: JobResponse = response
            .json()
            .await
            .map_err(|error| anyhow::anyhow!("invalid Jenkins job response: {error}"))?;
        Ok(body.builds)
    }

    async fn build_observed(&self, url: &str, idempotency_key: &str) -> anyhow::Result<Option<ObservedJob>> {
        let response = self
            .authorize(self.client.get(format!("{}/api/json", url.trim_end_matches('/'))))
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body: BuildStatus = response
            .json()
            .await
            .map_err(|error| anyhow::anyhow!("invalid Jenkins build response: {error}"))?;
        let phase = phase_from_build(body.building, body.result.as_deref());
        if matches!(phase, JobPhase::Succeeded | JobPhase::Failed) {
            self.delete_credential(&Self::credential_id(idempotency_key)).await;
        }
        Ok(Some(ObservedJob {
            name: url.to_owned(),
            operation_key: idempotency_key.to_owned(),
            phase,
        }))
    }

    // Existing transaction composition keeps repo/run/task/change identity explicit (same precedent as
    // `apps/server::jenkins_adapter::JenkinsAdapter::new`).
    #[allow(clippy::too_many_arguments)]
    fn build_params(
        &self,
        spec: &ManagedJobSpec,
        repo_id: &str,
        run_id: &str,
        task_id: &str,
        repository_change_id: &str,
        worker_config: &ManagedWorkerConfig,
        advisor: Option<&ModelDeployment>,
        credential_id: &str,
    ) -> BTreeMap<String, String> {
        let mut params = BTreeMap::new();
        params.insert(IDEMPOTENCY_PARAMETER.into(), spec.operation_key.clone());
        params.insert(CREDENTIAL_PARAMETER.into(), credential_id.to_owned());
        params.insert("AGENT_WORKER_PLATFORM_URL".into(), worker_config.platform_url.clone());
        params.insert("AGENT_WORKER_REPOSITORY_ID".into(), repo_id.to_owned());
        params.insert("AGENT_WORKER_AGENT_RUN_ID".into(), run_id.to_owned());
        params.insert("AGENT_WORKER_TASK_ID".into(), task_id.to_owned());
        params.insert("AGENT_WORKER_REPOSITORY_CHANGE_ID".into(), repository_change_id.to_owned());
        params.insert("AGENT_WORKER_REPOSITORY_URL".into(), worker_config.repository_url.clone());
        params.insert("AGENT_WORKER_BASE_REF".into(), worker_config.base_ref.clone());
        params.insert("AGENT_WORKER_WORKSPACE".into(), "/workspace".into());
        params.insert("AGENT_WORKER_MODEL_URL".into(), worker_config.model_url.clone());
        params.insert("AGENT_WORKER_MODEL_ID".into(), worker_config.model_id.clone());
        params.insert("AGENT_WORKER_MAX_MODEL_ROUNDS".into(), worker_config.max_model_rounds.to_string());
        params.insert("AGENT_WORKER_MAX_TOOL_CALLS".into(), worker_config.max_tool_calls.to_string());
        params.insert("AGENT_WORKER_MODEL_TOOL_CALL_MODE".into(), worker_config.model_tool_call_mode.clone());
        params.insert("AGENT_WORKER_MODEL_REQUEST_TIMEOUT_SECONDS".into(), worker_config.model_request_timeout_seconds.to_string());
        params.insert("AGENT_WORKER_MODE".into(), worker_config.worker_mode.clone());
        params.insert("AGENT_WORKER_TASK_PROMPT".into(), worker_config.task_prompt.clone());
        params.insert("AGENT_WORKER_CHECK_COMMAND".into(), worker_config.check_command.clone());
        params.insert("AGENT_WORKER_ALLOWED_COMMANDS".into(), worker_config.allowed_commands.clone());
        params.insert(
            "AGENT_WORKER_COMMAND_TIMEOUT_SECONDS".into(),
            worker_config.command_timeout_seconds.clone(),
        );
        if let Some(hard_cap) = &worker_config.command_hard_cap_seconds {
            params.insert("AGENT_WORKER_COMMAND_HARD_CAP_SECONDS".into(), hard_cap.clone());
        }
        params.insert("AGENT_WORKER_TLS_INSECURE".into(), worker_config.tls_insecure.clone());
        if let Some(skills) = &worker_config.skills {
            params.insert("AGENT_WORKER_SKILLS".into(), skills.clone());
        }
        if let Some(skillsets) = &worker_config.stage_skillsets {
            params.insert("AGENT_WORKER_STAGE_SKILLSETS".into(), skillsets.clone());
        }
        if !worker_config.review_instructions.is_empty() {
            params.insert("AGENT_WORKER_REVIEW_INSTRUCTIONS".into(), worker_config.review_instructions.clone());
        }
        if let Some(max_chars) = worker_config.history_max_chars {
            params.insert("AGENT_WORKER_HISTORY_MAX_CHARS".into(), max_chars.to_string());
        }
        if let Some(masking) = &worker_config.masking {
            params.insert("AGENT_WORKER_MASKING".into(), masking.clone());
        }
        if let Some(input_budget) = &worker_config.input_budget {
            params.insert("AGENT_WORKER_INPUT_BUDGET".into(), input_budget.clone());
        }
        if let Some(command_output) = &worker_config.command_output {
            params.insert("AGENT_WORKER_COMMAND_OUTPUT".into(), command_output.clone());
        }
        if let Some(image) = &worker_config.validation_image {
            params.insert("AGENT_WORKER_VALIDATION_IMAGE".into(), image.clone());
        }
        if let Some(command) = &worker_config.evidence_test_command {
            params.insert("AGENT_WORKER_EVIDENCE_TEST_COMMAND".into(), command.clone());
        }
        if let Some(process) = &worker_config.process {
            params.insert("AGENT_WORKER_PROCESS".into(), process.clone());
        }
        if let Some(advisor) = advisor {
            params.insert("AGENT_WORKER_ADVISOR_DEPLOYMENT_ID".into(), advisor.id.clone());
            params.insert("AGENT_WORKER_ADVISOR_MODEL_URL".into(), advisor.base_url.clone());
            params.insert("AGENT_WORKER_ADVISOR_MODEL_ID".into(), advisor.model_id.clone());
        }
        params
    }
}

fn phase_from_build(building: bool, result: Option<&str>) -> JobPhase {
    if building {
        return JobPhase::Running;
    }
    match result {
        Some("SUCCESS") => JobPhase::Succeeded,
        Some("FAILURE") | Some("UNSTABLE") | Some("ABORTED") => JobPhase::Failed,
        _ => JobPhase::Unknown,
    }
}

fn idempotency_of(actions: &[Action]) -> Option<&str> {
    actions
        .iter()
        .flat_map(|action| action.parameters.iter())
        .find(|parameter| parameter.name == IDEMPOTENCY_PARAMETER)
        .and_then(|parameter| parameter.value.as_deref())
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl AgentExecutionAdapter for JenkinsAgentExecutionAdapter {
    async fn submit(&self, request: ManagedCreateRequest<'_>) -> anyhow::Result<()> {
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
        if review_fix_expected {
            anyhow::bail!("the Jenkins adapter does not support bound AI review fixes");
        }
        if task_id.trim().is_empty() {
            anyhow::bail!("managed task id is empty");
        }
        if repository_change_id.trim().is_empty() {
            anyhow::bail!("managed repository change id is empty");
        }
        if worker_platform_base_url.trim().is_empty() {
            anyhow::bail!("worker-visible platform base URL is empty");
        }
        if self.lookup(&spec.operation_key).await?.is_some() {
            return Ok(());
        }
        let grant_token = grant_token.ok_or_else(|| anyhow::anyhow!("managed Agent Run did not return a grant token"))?;
        if grant_token.trim().is_empty() {
            anyhow::bail!("managed Agent Run did not return a grant token");
        }

        let mut worker_config = ManagedWorkerConfig::from_env_for_deployment(worker_platform_base_url, task_prompt, deployment)?;
        worker_config.stage_skillsets = resolved_skillsets
            .filter(|pins| pins.as_array().is_some_and(|items| !items.is_empty()))
            .map(serde_json::Value::to_string);
        worker_config.review_instructions = if matches!(role, agent_controller_core::ProfileRole::Reviewer | agent_controller_core::ProfileRole::Supervisor) {
            review_instructions.unwrap_or_default().to_owned()
        } else { String::new() };
        worker_config.worker_mode = worker_mode_for(role).into();
        worker_config.max_model_rounds = max_model_rounds;
        worker_config.max_tool_calls = max_tool_calls;
        worker_config.process = process;
        let checkout = platform
            .repository_checkout(repo_id, worker_platform_base_url)
            .await
            .map_err(|error| error.context("find the repository of the task to clone"))?;
        worker_config.repository_url = checkout.clone_url;
        if let Some(base_ref) = checkout.base_ref {
            worker_config.base_ref = base_ref;
        }

        // REQ-MGW-001: the platform issues no provider key, and this adapter does not route a run through the gateway, so a key
        // held in the platform SecretStore cannot reach its model.
        if deployment.credential_ref.store == "platform" || advisor.as_ref().is_some_and(|advisor| advisor.credential_ref.store == "platform") {
            anyhow::bail!("the deployment's key is in the platform SecretStore and the platform issues no provider key; the Jenkins adapter does not route runs through the model gateway");
        }

        let credential_id = Self::credential_id(&spec.operation_key);
        let secret = serde_json::json!({"platform_token": grant_token});
        self.create_credential(&credential_id, &secret.to_string()).await?;

        let params = self.build_params(
            spec,
            repo_id,
            run_id,
            task_id,
            repository_change_id,
            &worker_config,
            advisor.as_ref(),
            &credential_id,
        );
        if let Err(error) = self.trigger(&params).await {
            self.delete_credential(&credential_id).await;
            return Err(error);
        }
        tracing::info!(job = %self.job, operation_key = %spec.operation_key, "managed agent Jenkins build triggered");
        Ok(())
    }

    async fn submit_recovery(
        &self,
        spec: &ManagedJobSpec,
        recovery: &ResumedAgentRun,
        // A Jenkins build reads its model settings from its own pipeline, not from the catalog.
        _deployment: &ModelDeployment,
        worker_platform_base_url: &str,
        // A Jenkins build runs no image of the catalog, so there is no registry to pull from.
        _platform: &PlatformTaskClient,
    ) -> anyhow::Result<()> {
        if worker_platform_base_url.trim().is_empty() {
            anyhow::bail!("worker-visible platform base URL is empty");
        }
        if let Some(operation) = self.lookup(&spec.operation_key).await?
            && self.observe(&operation).await?.is_some()
        {
            return Ok(());
        }
        if recovery.grant_token.trim().is_empty() {
            anyhow::bail!("recovery did not return a grant token");
        }
        let credential_id = Self::credential_id(&spec.operation_key);
        let secret = serde_json::json!({"platform_token": recovery.grant_token}).to_string();
        self.create_credential(&credential_id, &secret).await?;

        let mut params = BTreeMap::new();
        params.insert(IDEMPOTENCY_PARAMETER.into(), spec.operation_key.clone());
        params.insert(CREDENTIAL_PARAMETER.into(), credential_id.clone());
        params.insert("PLATFORM_BASE_URL".into(), worker_platform_base_url.to_owned());
        params.insert("PLATFORM_REPOSITORY_ID".into(), recovery.repo_id.clone());
        params.insert("PLATFORM_AGENT_RUN_ID".into(), recovery.run_id.clone());
        params.insert("PLATFORM_CHECKPOINT_ID".into(), recovery.checkpoint_id.clone());
        params.insert("PLATFORM_WORKSPACE_REF".into(), recovery.workspace.ref_name.clone());
        params.insert("PLATFORM_TASK_ID".into(), recovery.task_id.clone());
        params.insert("PLATFORM_REPOSITORY_CHANGE_ID".into(), recovery.repository_change_id.clone());

        if let Err(error) = self.trigger(&params).await {
            self.delete_credential(&credential_id).await;
            return Err(error);
        }
        tracing::info!(job = %self.job, operation_key = %spec.operation_key, run_id = %recovery.run_id, "managed agent Jenkins recovery build triggered");
        Ok(())
    }

    async fn lookup(&self, idempotency_key: &str) -> anyhow::Result<Option<AgentExecutionReference>> {
        if idempotency_key.trim().is_empty() {
            anyhow::bail!("Jenkins idempotency key must not be empty");
        }
        for item in self.queue_items().await? {
            if item.task.name != self.job {
                continue;
            }
            if idempotency_of(&item.actions) == Some(idempotency_key) {
                return Ok(Some(AgentExecutionReference {
                    operation_ref: format!("queue:{}", item.id),
                    idempotency_key: idempotency_key.to_owned(),
                }));
            }
        }
        for build in self.builds().await? {
            if idempotency_of(&build.actions) == Some(idempotency_key) {
                return Ok(Some(AgentExecutionReference {
                    operation_ref: build.url,
                    idempotency_key: idempotency_key.to_owned(),
                }));
            }
        }
        Ok(None)
    }

    async fn observe(&self, operation: &AgentExecutionReference) -> anyhow::Result<Option<ObservedJob>> {
        if let Some(queue_id) = operation.operation_ref.strip_prefix("queue:") {
            let items = self.queue_items().await?;
            let Some(item) = items.into_iter().find(|item| item.id.to_string() == queue_id) else {
                return Ok(None);
            };
            if let Some(executable) = item.executable {
                return self.build_observed(&executable.url, &operation.idempotency_key).await;
            }
            let phase = if item.cancelled { JobPhase::Failed } else { JobPhase::Pending };
            return Ok(Some(ObservedJob {
                name: operation.operation_ref.clone(),
                operation_key: operation.idempotency_key.clone(),
                phase,
            }));
        }
        self.build_observed(&operation.operation_ref, &operation.idempotency_key).await
    }

    async fn cancel(&self, operation: &AgentExecutionReference) -> anyhow::Result<AgentExecutionCancellation> {
        if let Some(queue_id) = operation.operation_ref.strip_prefix("queue:") {
            let url = {
                let mut url = self.url(&["queue", "cancelItem"])?;
                url.query_pairs_mut().append_pair("id", queue_id);
                url
            };
            self.authorize(self.client.post(url)).send().await?;
        } else {
            let stop_url = Url::parse(&format!("{}/stop", operation.operation_ref.trim_end_matches('/')))?;
            let response = self.authorize(self.client.post(stop_url)).send().await?;
            if !response.status().is_success() && response.status() != StatusCode::NOT_FOUND {
                anyhow::bail!("Jenkins cancel returned {}", response.status());
            }
        }
        match self.observe(operation).await? {
            Some(observed) if matches!(observed.phase, JobPhase::Running | JobPhase::Pending) => {
                Ok(AgentExecutionCancellation::Pending)
            }
            _ => {
                self.delete_credential(&Self::credential_id(&operation.idempotency_key)).await;
                Ok(AgentExecutionCancellation::Confirmed)
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct QueueResponse {
    #[serde(default)]
    items: Vec<QueueItem>,
}

#[derive(Debug, Deserialize)]
struct QueueItem {
    id: i64,
    #[serde(default)]
    cancelled: bool,
    task: QueueTask,
    #[serde(default)]
    actions: Vec<Action>,
    executable: Option<Executable>,
}

#[derive(Debug, Deserialize)]
struct QueueTask {
    name: String,
}

#[derive(Debug, Deserialize)]
struct Executable {
    url: String,
}

#[derive(Debug, Deserialize)]
struct JobResponse {
    #[serde(default)]
    builds: Vec<Build>,
}

#[derive(Debug, Deserialize)]
struct Build {
    url: String,
    #[serde(default)]
    actions: Vec<Action>,
}

#[derive(Debug, Deserialize)]
struct BuildStatus {
    #[serde(default)]
    building: bool,
    result: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Action {
    #[serde(default)]
    parameters: Vec<Parameter>,
}

#[derive(Debug, Deserialize)]
struct Parameter {
    name: String,
    value: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_id_sanitizes_an_operation_key_with_colons() {
        assert_eq!(
            JenkinsAgentExecutionAdapter::credential_id("managed:repo-1:task-1"),
            "agent-run-managed_repo-1_task-1"
        );
    }

    #[test]
    fn managed_review_sends_profile_instructions_and_pinned_skillsets_to_jenkins() {
        let adapter = JenkinsAgentExecutionAdapter::new(
            reqwest::Client::new(), "http://jenkins".into(), "review".into(), None,
        ).unwrap();
        let mut config = crate::tests::test_worker_config();
        config.review_instructions = "Check authorization boundaries.\nRead the policy.".into();
        config.stage_skillsets = Some(r#"[{"skillset":"review","version":2}]"#.into());
        let params = adapter.build_params(
            &crate::tests::test_job_spec(), "repo", "run", "task", "change", &config, None, "credential",
        );
        assert_eq!(params.get("AGENT_WORKER_REVIEW_INSTRUCTIONS"), Some(&config.review_instructions));
        assert_eq!(params.get("AGENT_WORKER_STAGE_SKILLSETS"), config.stage_skillsets.as_ref());
    }

    #[test]
    fn phase_from_build_maps_jenkins_results() {
        assert_eq!(phase_from_build(true, None), JobPhase::Running);
        assert_eq!(phase_from_build(false, Some("SUCCESS")), JobPhase::Succeeded);
        assert_eq!(phase_from_build(false, Some("FAILURE")), JobPhase::Failed);
        assert_eq!(phase_from_build(false, Some("ABORTED")), JobPhase::Failed);
        assert_eq!(phase_from_build(false, None), JobPhase::Unknown);
    }

    #[test]
    fn idempotency_of_finds_the_declared_parameter_among_other_actions() {
        let actions = vec![
            Action { parameters: vec![] },
            Action {
                parameters: vec![
                    Parameter { name: "OTHER".into(), value: Some("x".into()) },
                    Parameter { name: IDEMPOTENCY_PARAMETER.into(), value: Some("op-key-1".into()) },
                ],
            },
        ];
        assert_eq!(idempotency_of(&actions), Some("op-key-1"));
    }

    #[test]
    fn queue_response_parses_a_real_jenkins_queue_item_shape() {
        let body = serde_json::json!({
            "items": [{
                "id": 42,
                "cancelled": false,
                "task": {"name": "agent-harness"},
                "actions": [{"parameters": [{"name": "PLATFORM_IDEMPOTENCY_KEY", "value": "op-1"}]}],
                "executable": null
            }]
        });
        let response: QueueResponse = serde_json::from_value(body).unwrap();
        assert_eq!(response.items.len(), 1);
        assert_eq!(response.items[0].id, 42);
        assert_eq!(idempotency_of(&response.items[0].actions), Some("op-1"));
    }
}

/// Live check against a real Jenkins (opt-in: `TEST_JENKINS_BASE_URL`, e.g.
/// `http://127.0.0.1:8090` from `demo/docker-compose.yml`'s `jenkins`
/// service). Silently skipped otherwise -- this proves the adapter against
/// Jenkins' own queue/build/credentials APIs, not a reference double of
/// them, per this task's own trap: a Jenkins SUCCESS alone is not enough,
/// so the job is made to prove the secret actually arrived (its length,
/// derived inside the build, not the value itself) and the test asserts
/// *exactly one* queue/build entry ever carries a given idempotency key,
/// across a simulated lost response and a simulated controller restart.
#[cfg(test)]
mod live_jenkins {
    use super::*;
    use crate::ResumedWorkspace;
    use agent_controller_core::ManagedJobSpec;

    const JENKINSFILE: &str = r#"
pipeline {
  agent any
  parameters {
    string(name: 'PLATFORM_IDEMPOTENCY_KEY', defaultValue: '')
    string(name: 'PLATFORM_CREDENTIAL_ID', defaultValue: '')
    string(name: 'PLATFORM_AGENT_RUN_ID', defaultValue: '')
    string(name: 'PLATFORM_BASE_URL', defaultValue: '')
    string(name: 'PLATFORM_REPOSITORY_ID', defaultValue: '')
    string(name: 'PLATFORM_CHECKPOINT_ID', defaultValue: '')
    string(name: 'PLATFORM_WORKSPACE_REF', defaultValue: '')
    string(name: 'PLATFORM_TASK_ID', defaultValue: '')
    string(name: 'PLATFORM_REPOSITORY_CHANGE_ID', defaultValue: '')
    string(name: 'SLEEP_SECONDS', defaultValue: '20')
  }
  stages {
    stage('run') {
      steps {
        sleep time: params.SLEEP_SECONDS.toInteger(), unit: 'SECONDS'
        script {
          if (params.PLATFORM_CREDENTIAL_ID?.trim()) {
            withCredentials([string(credentialsId: params.PLATFORM_CREDENTIAL_ID, variable: 'PLATFORM_GRANT_JSON')]) {
              sh 'echo "harness saw a secret of length $(printf %s "$PLATFORM_GRANT_JSON" | wc -c)"'
            }
          } else {
            echo 'harness saw no credential'
          }
        }
      }
    }
  }
}
"#;

    fn base_url() -> Option<String> {
        std::env::var("TEST_JENKINS_BASE_URL").ok().filter(|value| !value.trim().is_empty())
    }

    async fn provision_job(base_url: &str, job: &str) {
        let client = reqwest::Client::new();
        // Idempotent: a rerun against the same Jenkins must not fail on "job already exists".
        let _ = client.post(format!("{base_url}/job/{job}/doDelete")).send().await;
        let config_xml = format!(
            "<?xml version='1.1' encoding='UTF-8'?>\n\
<flow-definition plugin=\"workflow-job\">\n\
  <actions/>\n\
  <description>agent-controller JenkinsAgentExecutionAdapter live test (ai-product-lifecycle-workbench 4.7)</description>\n\
  <keepDependencies>false</keepDependencies>\n\
  <properties/>\n\
  <definition class=\"org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition\" plugin=\"workflow-cps\">\n\
    <script>{}</script>\n\
    <sandbox>true</sandbox>\n\
  </definition>\n\
  <triggers/>\n\
  <disabled>false</disabled>\n\
</flow-definition>",
            xml_escape(JENKINSFILE),
        );
        let response = client
            .post(format!("{base_url}/createItem?name={job}"))
            .header(reqwest::header::CONTENT_TYPE, "application/xml")
            .body(config_xml)
            .send()
            .await
            .expect("create Jenkins test job");
        assert!(response.status().is_success(), "Jenkins test job creation failed: {}", response.status());

        // A Jenkinsfile-defined `parameters{}` block only takes effect after Jenkins has parsed the
        // file once (same well-known limitation `scripts/setup-jenkins-demo.sh` works around): the
        // very first build must be a plain, unparameterized trigger.
        client.post(format!("{base_url}/job/{job}/build")).send().await.expect("register Jenkinsfile parameters");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let body: serde_json::Value = client
                .get(format!("{base_url}/job/{job}/lastBuild/api/json"))
                .send()
                .await
                .expect("poll registration build")
                .json()
                .await
                .unwrap_or_default();
            if body.get("building").and_then(serde_json::Value::as_bool) == Some(false) {
                break;
            }
            assert!(std::time::Instant::now() <= deadline, "Jenkinsfile parameter registration build never finished");
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }

    /// Counts every queue item and build, across the whole job, that carries this idempotency key --
    /// the property the task asks to prove is "exactly one", not "lookup finds one" (lookup returning
    /// the first match would not catch a second, forgotten one).
    async fn count_matching(adapter: &JenkinsAgentExecutionAdapter, idempotency_key: &str) -> usize {
        let queued = adapter
            .queue_items()
            .await
            .expect("list Jenkins queue")
            .into_iter()
            .filter(|item| item.task.name == adapter.job && idempotency_of(&item.actions) == Some(idempotency_key))
            .count();
        let built = adapter
            .builds()
            .await
            .expect("list Jenkins builds")
            .into_iter()
            .filter(|build| idempotency_of(&build.actions) == Some(idempotency_key))
            .count();
        queued + built
    }

    async fn wait_until_terminal(adapter: &JenkinsAgentExecutionAdapter, operation_key: &str, deadline_seconds: u64) -> ObservedJob {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(deadline_seconds);
        loop {
            let operation = adapter.lookup(operation_key).await.expect("lookup").expect("operation must still be resolvable");
            if let Some(observed) = adapter.observe(&operation).await.expect("observe")
                && matches!(observed.phase, JobPhase::Succeeded | JobPhase::Failed)
            {
                return observed;
            }
            if std::time::Instant::now() > deadline {
                panic!("Jenkins build for {operation_key} did not reach a terminal phase in {deadline_seconds}s");
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    fn unused_platform() -> PlatformTaskClient {
        PlatformTaskClient::new("http://platform.invalid", "unused").unwrap()
    }

    fn unused_deployment() -> ModelDeployment {
        serde_json::from_value(serde_json::json!({
            "id": "d", "version": 1, "provider": "openai-compatible", "model_id": "m",
            "base_url": "http://x/v1", "compatibility_profile": "ollama-json-content-v1",
            "credential_ref": {"store": "kubernetes", "name": "k"}, "ready": true, "max_concurrency": 4
        })).unwrap()
    }

    fn recovery(operation_key_suffix: &str, grant_token: &str) -> (ManagedJobSpec, ResumedAgentRun) {
        // The operation key must be unique per test invocation, not just per test case: it is also the
        // seed of the Jenkins credential id, and a leftover credential from an earlier (e.g. failed) run
        // of the same test case must not collide with this one.
        let operation_key_suffix = format!("{operation_key_suffix}-{}", uuid::Uuid::new_v4().simple());
        let spec = ManagedJobSpec {
            name: format!("agent-live-{operation_key_suffix}"),
            operation_key: format!("agent-live-test:{operation_key_suffix}"),
            image_digest: "n/a".into(),
            service_account: "n/a".into(),
            runtime_class: None,
            cpu_limit: "100m".into(),
            memory_limit: "128Mi".into(),
            deadline_seconds: 300, idle_seconds: 900,
        };
        let recovery = ResumedAgentRun {
            repo_id: "repo-live".into(),
            organization_id: None,
            run_id: format!("run-{operation_key_suffix}"),
            parent_run_id: "parent-run-live".into(),
            task_id: "task-live".into(),
            repository_change_id: "change-live".into(),
            task_prompt: "n/a".into(),
            profile_id: None,
            profile_version: None,
            max_model_rounds: 32,
            max_tool_calls: 256,
            checkpoint_id: "checkpoint-live".into(),
            fencing_epoch: 1,
            grant_token: grant_token.into(),
            workspace: ResumedWorkspace {
                branch: "agent/live-test".into(),
                ref_name: "refs/heads/agent/live-test".into(),
                base_sha: "0".repeat(40),
                commit_sha: "0".repeat(40),
            },
        };
        (spec, recovery)
    }

    #[tokio::test]
    async fn a_lost_submit_response_and_a_controller_restart_do_not_create_a_second_build() {
        let Some(base_url) = base_url() else {
            eprintln!("skipping: TEST_JENKINS_BASE_URL is not set");
            return;
        };
        let job = format!("agent-live-dedup-{}", uuid::Uuid::new_v4().simple());
        provision_job(&base_url, &job).await;
        let adapter = JenkinsAgentExecutionAdapter::new(reqwest::Client::new(), base_url.clone(), job, None).unwrap();
        let (spec, recovery) = recovery("dedup", "secret-grant-value-dedup");

        // First call: nothing exists yet, so this is a real first submit.
        adapter.submit_recovery(&spec, &recovery, &unused_deployment(), &base_url, &unused_platform()).await.expect("first submit_recovery");
        assert_eq!(count_matching(&adapter, &spec.operation_key).await, 1, "exactly one queue/build entry after the first submit");

        // Simulates the lost-response case: the caller never learned the first call succeeded and
        // retries with the same durable spec/recovery before the build has left the queue.
        adapter.submit_recovery(&spec, &recovery, &unused_deployment(), &base_url, &unused_platform()).await.expect("submit_recovery retried after a lost response");
        assert_eq!(count_matching(&adapter, &spec.operation_key).await, 1, "a lost-response retry must not create a second build");

        // Simulates a controller restart reconciling the same recovery once more, after the build has
        // had time to actually start.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        adapter.submit_recovery(&spec, &recovery, &unused_deployment(), &base_url, &unused_platform()).await.expect("submit_recovery after simulated restart");
        assert_eq!(count_matching(&adapter, &spec.operation_key).await, 1, "a restart reconciliation must not create a second build");

        let observed = wait_until_terminal(&adapter, &spec.operation_key, 60).await;
        assert_eq!(observed.phase, JobPhase::Succeeded, "the one real Jenkins build must actually run the harness and succeed");
    }

    #[tokio::test]
    async fn cancel_waits_for_the_real_build_to_stop_before_confirming() {
        let Some(base_url) = base_url() else {
            eprintln!("skipping: TEST_JENKINS_BASE_URL is not set");
            return;
        };
        let job = format!("agent-live-cancel-{}", uuid::Uuid::new_v4().simple());
        provision_job(&base_url, &job).await;
        let adapter = JenkinsAgentExecutionAdapter::new(reqwest::Client::new(), base_url.clone(), job, None).unwrap();
        let (spec, recovery) = recovery("cancel", "secret-grant-value-cancel");

        adapter.submit_recovery(&spec, &recovery, &unused_deployment(), &base_url, &unused_platform()).await.expect("submit_recovery for cancel test");

        // Cancelling a still-queued item is a legitimately immediate Confirmed (there is no running
        // process to wait for); the property under test -- "cancel waits for the stop" -- only shows up
        // once the build is actually running, so the test waits for that first.
        let running_deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let operation = loop {
            // Jenkins' own queue->build transition has a narrow window where an item can be found in
            // neither listing; tolerated here as a retry, not treated as the operation having vanished.
            if let Some(operation) = adapter.lookup(&spec.operation_key).await.expect("lookup")
                && let Some(observed) = adapter.observe(&operation).await.expect("observe")
                && observed.phase == JobPhase::Running
            {
                break operation;
            }
            assert!(std::time::Instant::now() <= running_deadline, "build never reached Running before the cancel test's deadline");
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        };

        // The job sleeps far longer than this test takes to reach and call cancel, so a Pending first
        // call is the only legitimate outcome here -- a build that happened to finish naturally in the
        // single-digit milliseconds between detecting Running and calling cancel would make this
        // assertion meaningless, which the long sleep rules out.
        let first = adapter.cancel(&operation).await.expect("first cancel call");
        assert_eq!(first, AgentExecutionCancellation::Pending, "a build still stopping must not be reported Confirmed");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match adapter.cancel(&operation).await.expect("poll cancel") {
                AgentExecutionCancellation::Confirmed => break,
                AgentExecutionCancellation::Pending => {
                    assert!(std::time::Instant::now() <= deadline, "cancel never confirmed within 30s");
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
        }
        let observed = adapter.observe(&operation).await.expect("observe after cancel").expect("build must still resolve after cancel");
        assert_eq!(observed.phase, JobPhase::Failed, "a stopped Jenkins build reports ABORTED, mapped to Failed");
    }
}
