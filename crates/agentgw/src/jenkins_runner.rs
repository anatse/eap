//! Jenkins external runner for repository-declared build tasks
//! (`repository-native-build-tasks` 2.2, REQ-RBT-003/REQ-RBT-004).
//!
//! The image allowlist/sandbox-policy trap this task names is already
//! closed upstream: `image_is_allowed` runs in
//! `run_validation_with_commands` before either runner is ever reached,
//! so a Jenkins-routed run is checked exactly like a Kubernetes-routed
//! one, never a second, looser path. What is new here is only *where*
//! the already-validated `image` + `command_script` run.
//!
//! Scope, named rather than silently assumed: this does not give each
//! task its own `image`/`network`/`cache` -- the existing single,
//! already-allowlisted `image` argument (`validate_proposed_change`'s own
//! parameter, unrelated to any one task's declared `image` field) still
//! governs the whole resolved command set, exactly like the Kubernetes
//! path today. A resolved command set whose tasks name more than one
//! distinct `runner` is refused outright ([`resolved_runner`]) rather
//! than guessed at -- interleaving two execution backends inside one
//! dependency graph is real, unsolved scope, not a silent degrade.
//!
//! Per-run secret delivery follows the same decision (D15) task 4.7 made
//! for the agent harness: the controller provisions a Jenkins Credential
//! (Secret Text) holding the ephemeral clone token, the job reads it via
//! `withCredentials` (masked in its console log), and the controller
//! deletes it once the build reaches a terminal state -- never a plain
//! build parameter. The actual checkout + `docker run $PLATFORM_IMAGE`
//! step lives in the Jenkins job's own Jenkinsfile
//! (`demo/jenkins/Jenkinsfile.build-task.example`), operator-installed,
//! the same reference-Jenkinsfile-is-the-real-one discipline
//! `scripts/setup-jenkins-demo.sh` already follows -- this module only
//! triggers that pre-configured job with parameters.

use crate::{McpError, ValidateProposedChangeOutput, ValidationCommand};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use reqwest::{Client, StatusCode};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    Local,
    Jenkins,
}

/// REQ-RBT-003: a repository names its own runner, but only a closed set
/// is actually dispatchable -- an unrecognized value is a real
/// validation error, not a silent fallback to `local` (which would make
/// a repository believe its declared runner ran, when it never did).
pub fn resolved_runner(commands: &[ValidationCommand]) -> Result<Runner, McpError> {
    let mut runners: Vec<&str> = commands.iter().map(|command| command.runner.as_deref().unwrap_or("local")).collect();
    runners.sort_unstable();
    runners.dedup();
    match runners.as_slice() {
        [] | ["local"] => Ok(Runner::Local),
        ["jenkins"] => Ok(Runner::Jenkins),
        [one] => Err(McpError::invalid_request(format!("unsupported task runner {one:?} (supported: local, jenkins)"), None)),
        _ => Err(McpError::invalid_request(
            format!("a single validation run cannot mix runners ({runners:?}) -- declare one runner for every task in this resolved set"),
            None,
        )),
    }
}

/// Not done here, named rather than hidden: no Basic/token auth against
/// Jenkins itself. Fine for an anonymous-access Jenkins (this task's own
/// live proof, `demo/docker-compose.yml`'s `jenkins`, is configured that
/// way, same as `scripts/setup-jenkins-demo.sh`'s own target); a
/// production, authenticated Jenkins needs that added before this runner
/// is pointed at it.
#[derive(Debug, Clone)]
pub struct JenkinsRunnerConfig {
    pub base_url: String,
    pub job: String,
}

/// Reads the deployment-level Jenkins configuration this runner needs --
/// a single, operator-configured build-task Jenkins job. Distinct env
/// var names from `apps/server::dev_verification`'s own Jenkins
/// integration (`APP_JENKINS_BASE_URL`), since a deployment may point
/// build-task execution and Dev verification at different Jenkins
/// instances or jobs.
pub fn jenkins_runner_config_from_env() -> Option<JenkinsRunnerConfig> {
    let base_url = std::env::var("APP_BUILD_TASK_JENKINS_BASE_URL").ok().filter(|value| !value.trim().is_empty())?;
    let job = std::env::var("APP_BUILD_TASK_JENKINS_JOB").ok().filter(|value| !value.trim().is_empty())?;
    Some(JenkinsRunnerConfig { base_url, job })
}

fn url(config: &JenkinsRunnerConfig, segments: &[&str]) -> Result<reqwest::Url, McpError> {
    let mut url = reqwest::Url::parse(&config.base_url).map_err(|error| McpError::internal_error(format!("invalid Jenkins base URL: {error}"), None))?;
    url.path_segments_mut().map_err(|()| McpError::internal_error("Jenkins base URL cannot be a base", None))?.extend(segments);
    Ok(url)
}

fn credential_id(idempotency_key: &str) -> String {
    let sanitized: String = idempotency_key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    format!("build-task-{sanitized}")
}

async fn create_credential(client: &Client, config: &JenkinsRunnerConfig, id: &str, secret: &str) -> Result<(), McpError> {
    let xml = format!(
        "<org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl>\
<scope>GLOBAL</scope><id>{}</id>\
<description>repository-native-build-tasks run secret (2.2)</description>\
<secret>{}</secret>\
</org.jenkinsci.plugins.plaincredentials.impl.StringCredentialsImpl>",
        xml_escape(id),
        xml_escape(secret),
    );
    let endpoint = url(config, &["credentials", "store", "system", "domain", "_", "createCredentials"])?;
    let response = client
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/xml")
        .body(xml)
        .send()
        .await
        .map_err(|error| McpError::internal_error(format!("failed to create Jenkins credential: {error}"), None))?;
    if !response.status().is_success() {
        return Err(McpError::internal_error(format!("Jenkins credential creation returned {}", response.status()), None));
    }
    Ok(())
}

/// Best-effort: a failed cleanup leaves one unused credential behind,
/// not a correctness problem for this one run's own result.
async fn delete_credential(client: &Client, config: &JenkinsRunnerConfig, id: &str) {
    let Ok(endpoint) = url(config, &["credentials", "store", "system", "domain", "_", "credential", id, "doDelete"]) else { return };
    if let Err(error) = client.post(endpoint).send().await {
        tracing::warn!(id, %error, "Jenkins build-task run credential cleanup failed (best-effort)");
    }
}

fn xml_escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn job_url(config: &JenkinsRunnerConfig, suffix: &str) -> Result<reqwest::Url, McpError> {
    let mut segments: Vec<&str> = vec!["job", &config.job];
    segments.extend(suffix.split('/').filter(|segment| !segment.is_empty()));
    url(config, &segments)
}

#[derive(Debug, Deserialize)]
struct QueueItem {
    executable: Option<Executable>,
    #[serde(default)]
    cancelled: bool,
}
#[derive(Debug, Deserialize)]
struct Executable {
    url: String,
}
#[derive(Debug, Deserialize)]
struct BuildStatus {
    #[serde(default)]
    building: bool,
    result: Option<String>,
}

/// Runs this resolved command set's own generated script
/// (`validation_commands_script`, the same one the Kubernetes path
/// runs) inside the operator-configured Jenkins job instead of a
/// Kubernetes Job. Returns the same `ValidateProposedChangeOutput`
/// shape either path produces, so the caller's own Check Run / per-task
/// persistence logic does not need to know which runner actually ran.
pub async fn run_validation_job_jenkins(
    config: &JenkinsRunnerConfig,
    client: &Client,
    clone_url: &str,
    pat_token: &str,
    sha: &str,
    image: &str,
    commands: &[ValidationCommand],
) -> Result<ValidateProposedChangeOutput, McpError> {
    if commands.iter().any(|command| !command.services.is_empty()) {
        return Err(McpError::invalid_request("runner jenkins does not support validation service profiles", None));
    }
    let script = crate::validation_commands_script(commands);
    let idempotency_key = format!("build-task-{}", uuid::Uuid::new_v4().simple());
    let credential_id = credential_id(&idempotency_key);
    create_credential(client, config, &credential_id, pat_token).await?;

    let mut params = std::collections::BTreeMap::new();
    params.insert("PLATFORM_IDEMPOTENCY_KEY".to_string(), idempotency_key.clone());
    params.insert("PLATFORM_CREDENTIAL_ID".to_string(), credential_id.clone());
    params.insert("PLATFORM_CLONE_URL".to_string(), clone_url.to_string());
    params.insert("PLATFORM_SHA".to_string(), sha.to_string());
    params.insert("PLATFORM_IMAGE".to_string(), image.to_string());
    params.insert("PLATFORM_SCRIPT_B64".to_string(), STANDARD.encode(script.as_bytes()));

    let trigger = job_url(config, "buildWithParameters")?;
    let response = client.post(trigger).form(&params).send().await.map_err(|error| {
        McpError::internal_error(format!("failed to trigger the Jenkins build-task job: {error}"), None)
    });
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            delete_credential(client, config, &credential_id).await;
            return Err(error);
        }
    };
    if !response.status().is_success() {
        delete_credential(client, config, &credential_id).await;
        return Err(McpError::internal_error(format!("Jenkins build-task trigger returned {}", response.status()), None));
    }
    let queue_location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    let build_url = match wait_for_build_url(client, queue_location.as_deref()).await {
        Ok(url) => url,
        Err(error) => {
            delete_credential(client, config, &credential_id).await;
            return Err(error);
        }
    };
    let outcome = match wait_for_terminal_result(client, &build_url).await {
        Ok(outcome) => outcome,
        Err(error) => {
            delete_credential(client, config, &credential_id).await;
            return Err(error);
        }
    };
    let logs = fetch_console_log(client, &build_url).await.unwrap_or_else(|error| format!("(failed to fetch Jenkins console log: {error})"));
    delete_credential(client, config, &credential_id).await;

    Ok(ValidateProposedChangeOutput {
        execution_id: None,
        succeeded: outcome == "completed",
        outcome: outcome.to_string(),
        logs: crate::truncate_validation_logs(logs, crate::VALIDATION_LOG_BYTE_LIMIT),
        sandbox_profile: "jenkins".to_string(),
        implementation_sha: None,
        check_context: None,
        evidence_url: None,
        task_id: None,
        reused_identities: Vec::new(),
        source_execution_ids: Vec::new(),
    })
}

async fn wait_for_build_url(client: &Client, queue_location: Option<&str>) -> Result<String, McpError> {
    let Some(queue_location) = queue_location else {
        return Err(McpError::internal_error("Jenkins trigger response did not contain a queue Location", None));
    };
    let queue_api = format!("{}/api/json", queue_location.trim_end_matches('/'));
    loop {
        let response = client
            .get(&queue_api)
            .send()
            .await
            .map_err(|error| McpError::internal_error(format!("failed to poll the Jenkins build queue: {error}"), None))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(McpError::internal_error("the Jenkins queue item disappeared before it became a build", None));
        }
        let item: QueueItem = response
            .json()
            .await
            .map_err(|error| McpError::internal_error(format!("invalid Jenkins queue response: {error}"), None))?;
        if item.cancelled {
            return Err(McpError::internal_error("the Jenkins build-task queue item was cancelled before it ran", None));
        }
        if let Some(executable) = item.executable {
            return Ok(executable.url);
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

async fn wait_for_terminal_result(client: &Client, build_url: &str) -> Result<&'static str, McpError> {
    loop {
        let response = client
            .get(format!("{}/api/json", build_url.trim_end_matches('/')))
            .send()
            .await
            .map_err(|error| McpError::internal_error(format!("failed to poll the Jenkins build: {error}"), None))?;
        let status: BuildStatus = response
            .json()
            .await
            .map_err(|error| McpError::internal_error(format!("invalid Jenkins build response: {error}"), None))?;
        if !status.building {
            return Ok(match status.result.as_deref() {
                Some("SUCCESS") => "completed",
                _ => "job failed",
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

async fn fetch_console_log(client: &Client, build_url: &str) -> Result<String, McpError> {
    client
        .get(format!("{}/consoleText", build_url.trim_end_matches('/')))
        .send()
        .await
        .map_err(|error| McpError::internal_error(format!("failed to fetch Jenkins console log: {error}"), None))?
        .text()
        .await
        .map_err(|error| McpError::internal_error(format!("invalid Jenkins console log response: {error}"), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(id: &str, runner: Option<&str>) -> ValidationCommand {
        ValidationCommand { id: id.into(), task_type: "build".into(), command: vec!["true".into()], contexts: Vec::new(), runner: runner.map(str::to_owned), services: Vec::new(), image: None }
    }

    #[test]
    fn no_declared_runner_or_local_resolves_to_local() {
        assert_eq!(resolved_runner(&[command("a", None)]).unwrap(), Runner::Local);
        assert_eq!(resolved_runner(&[command("a", Some("local")), command("b", None)]).unwrap(), Runner::Local);
    }

    #[test]
    fn a_consistent_jenkins_graph_resolves_to_jenkins() {
        assert_eq!(resolved_runner(&[command("a", Some("jenkins")), command("b", Some("jenkins"))]).unwrap(), Runner::Jenkins);
    }

    #[test]
    fn an_unsupported_runner_is_a_real_error_not_a_silent_fallback() {
        let error = resolved_runner(&[command("a", Some("circleci"))]).unwrap_err();
        assert!(error.message.contains("unsupported task runner"), "{error:?}");
    }

    #[test]
    fn a_mixed_runner_graph_is_refused() {
        let error = resolved_runner(&[command("a", Some("local")), command("b", Some("jenkins"))]).unwrap_err();
        assert!(error.message.contains("cannot mix runners"), "{error:?}");
    }

    #[tokio::test]
    async fn validation_service_profiles_are_rejected_before_any_jenkins_request() {
        // An invalid URL makes an attempted HTTP request distinguishable from admission.
        let config = JenkinsRunnerConfig { base_url: "not-a-url".into(), job: "must-not-run".into() };
        let mut command = command("test", Some("jenkins"));
        command.services = vec!["postgres-vector".into()];
        let error = run_validation_job_jenkins(&config, &Client::new(), "https://example.test/repo.git", "must-not-provision", &"a".repeat(40), "image", &[command]).await.unwrap_err();
        assert_eq!(error.message, "runner jenkins does not support validation service profiles");
    }

    #[test]
    fn credential_id_sanitizes_an_idempotency_key() {
        assert_eq!(credential_id("build-task-abc:def"), "build-task-build-task-abc_def");
    }
}

/// Live check against a real Jenkins (opt-in: `TEST_JENKINS_BASE_URL`,
/// e.g. `http://127.0.0.1:8090` from `demo/docker-compose.yml`'s
/// `jenkins` service). Silently skipped otherwise. This demo Jenkins has
/// no `docker` available (`demo/jenkins/plugins.txt`/`Dockerfile`
/// install no Docker-in-Jenkins), so the test job does not actually
/// isolate `PLATFORM_IMAGE` -- it proves the controller side (credential
/// provisioning/masking, trigger, poll, console log, success/failure
/// mapping) against a real Jenkins, not a reference double of one; the
/// real `docker run $PLATFORM_IMAGE` step is the operator-installed
/// Jenkinsfile's own job (`demo/jenkins/Jenkinsfile.build-task.example`),
/// outside what this test can exercise without a Docker-capable agent.
#[cfg(test)]
mod live_jenkins {
    use super::*;

    const JENKINSFILE: &str = r#"
pipeline {
  agent any
  parameters {
    string(name: 'PLATFORM_IDEMPOTENCY_KEY', defaultValue: '')
    string(name: 'PLATFORM_CREDENTIAL_ID', defaultValue: '')
    string(name: 'PLATFORM_CLONE_URL', defaultValue: '')
    string(name: 'PLATFORM_SHA', defaultValue: '')
    string(name: 'PLATFORM_IMAGE', defaultValue: '')
    string(name: 'PLATFORM_SCRIPT_B64', defaultValue: '')
  }
  stages {
    stage('run') {
      steps {
        script {
          if (params.PLATFORM_CREDENTIAL_ID?.trim()) {
            withCredentials([string(credentialsId: params.PLATFORM_CREDENTIAL_ID, variable: 'PLATFORM_GIT_TOKEN')]) {
              sh 'echo "harness saw a credential of length $(printf %s "$PLATFORM_GIT_TOKEN" | wc -c)"'
            }
          }
          sh 'mkdir -p /tmp/workspace'
          sh 'printf %s "$PLATFORM_SCRIPT_B64" | base64 -d > /tmp/run.sh'
          sh 'sh /tmp/run.sh'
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
        let client = Client::new();
        let _ = client.post(format!("{base_url}/job/{job}/doDelete")).send().await;
        let config_xml = format!(
            "<?xml version='1.1' encoding='UTF-8'?>\n\
<flow-definition plugin=\"workflow-job\">\n\
  <actions/>\n\
  <description>agentgw JenkinsRunner live test (repository-native-build-tasks 2.2)</description>\n\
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
        // file once.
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

    #[tokio::test]
    async fn run_validation_job_jenkins_runs_the_real_generated_script_and_masks_the_credential() {
        let Some(base_url) = base_url() else {
            eprintln!("skipping: TEST_JENKINS_BASE_URL is not set");
            return;
        };
        let job = format!("agentgw-jenkins-runner-success-{}", uuid::Uuid::new_v4().simple());
        provision_job(&base_url, &job).await;
        let config = JenkinsRunnerConfig { base_url, job: job.clone() };
        let secret_token = "super-secret-clone-token-value";
        let commands = vec![ValidationCommand { id: "build".into(), task_type: "build".into(), command: vec!["true".into()], contexts: Vec::new(), runner: Some("jenkins".into()), services: Vec::new(), image: None }];

        let output = run_validation_job_jenkins(&config, &Client::new(), "https://example.test/repo.git", secret_token, &"a".repeat(40), "irrelevant-image", &commands)
            .await
            .expect("run_validation_job_jenkins");

        assert!(output.succeeded, "outcome: {}, logs: {}", output.outcome, output.logs);
        assert!(output.logs.contains("TASK_RESULT id=build type=build status=success"), "{}", output.logs);
        assert!(!output.logs.contains(secret_token), "the clone credential must never appear in the console log");

        let _ = Client::new().post(format!("{}/job/{job}/doDelete", config.base_url)).send().await;
    }

    #[tokio::test]
    async fn run_validation_job_jenkins_reports_failure_for_a_failing_task() {
        let Some(base_url) = base_url() else {
            eprintln!("skipping: TEST_JENKINS_BASE_URL is not set");
            return;
        };
        let job = format!("agentgw-jenkins-runner-failure-{}", uuid::Uuid::new_v4().simple());
        provision_job(&base_url, &job).await;
        let config = JenkinsRunnerConfig { base_url, job: job.clone() };
        let commands = vec![ValidationCommand { id: "build".into(), task_type: "build".into(), command: vec!["false".into()], contexts: Vec::new(), runner: Some("jenkins".into()), services: Vec::new(), image: None }];

        let output = run_validation_job_jenkins(&config, &Client::new(), "https://example.test/repo.git", "irrelevant-token", &"a".repeat(40), "irrelevant-image", &commands)
            .await
            .expect("run_validation_job_jenkins");

        assert!(!output.succeeded, "a failing declared task must not report success");
        assert!(output.logs.contains("status=failure"), "{}", output.logs);

        let _ = Client::new().post(format!("{}/job/{job}/doDelete", config.base_url)).send().await;
    }
}
