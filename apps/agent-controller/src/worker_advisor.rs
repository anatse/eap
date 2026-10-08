//! REQ-ACI-016: the advisor -- one short answer from a stronger model at a stage of the attempt.
//!
//! The advisor is a platform primitive, not a tool the executing model can pick: the stage code asks,
//! the platform counts (the limit is the profile's `advisor_consultations_per_attempt`, enforced where
//! the count is kept), and only then is the model called. The request carries no tools and goes out under
//! the advisor deployment's own key, never under the run's grant, so the advisor can neither write nor
//! reach a platform tool, and the run's scope is not touched.

use super::{truncate, ModelToolCallMode, OpenAiCompatibleAdapter, Worker};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::env;

/// What the advisor is asked to be. The advice is text for the executing model's history.
const ADVISOR_SYSTEM: &str = "You advise a weaker coding model that is working on a task in a repository. You cannot run anything and have no tools. Reply with short, concrete advice (at most 12 lines): what to do first, what to avoid. Do not write the whole solution.";

/// Characters of context handed to the advisor besides the question: a digest, not the whole history.
const ADVISOR_CONTEXT_CHARS: usize = 6000;

/// The advisor deployment as the controller put it into the worker's environment
/// (`AGENT_WORKER_ADVISOR_*`). Absent when the profile names no advisor or allows no consultation.
#[derive(Clone, Debug)]
pub struct AdvisorConfig {
    pub deployment_catalog_entity_id: String,
    pub model_url: String,
    pub model_id: String,
    pub api_key: String,
    /// The advisor deployment's own silence limit (`AGENT_WORKER_ADVISOR_REQUEST_TIMEOUT_SECONDS`).
    pub request_timeout: std::time::Duration,
}

/// Reads the advisor from the environment. All three variables or none: a half-described advisor
/// stops the worker at start, never a run that silently has no advisor it was promised.
pub fn advisor_from_env() -> Result<Option<AdvisorConfig>> {
    let read = |name: &str| env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let (deployment_id, url, id, key) = (read("AGENT_WORKER_ADVISOR_DEPLOYMENT_ID"), read("AGENT_WORKER_ADVISOR_MODEL_URL"), read("AGENT_WORKER_ADVISOR_MODEL_ID"), read("AGENT_WORKER_ADVISOR_API_KEY"));
    match (deployment_id, url, id, key) {
        (None, None, None, None) => Ok(None),
        (Some(deployment_catalog_entity_id), Some(url), Some(model_id), Some(api_key)) => Ok(Some(AdvisorConfig { deployment_catalog_entity_id, model_url: url.trim_end_matches('/').to_owned(), model_id, api_key, request_timeout: super::request_timeout_from_env("AGENT_WORKER_ADVISOR_REQUEST_TIMEOUT_SECONDS")? })),
        _ => bail!("AGENT_WORKER_ADVISOR_DEPLOYMENT_ID, AGENT_WORKER_ADVISOR_MODEL_URL, AGENT_WORKER_ADVISOR_MODEL_ID and AGENT_WORKER_ADVISOR_API_KEY are set together or not at all"),
    }
}

/// How one consultation ended. `Refused` is an answer too: the stage goes on without advice and says so.
#[derive(Debug, Eq, PartialEq)]
pub enum Consultation {
    Advice(String),
    Refused(String),
}

/// What the platform answers to "may I consult the advisor for this run".
#[derive(Debug, Deserialize)]
struct Grant {
    granted: bool,
    used: u32,
    limit: u32,
}

impl Worker {
    /// Asks the advisor for `purpose` (`plan` or `failure`). The consultation is counted when it starts,
    /// so a call that fails still spends it: the limit bounds calls, not answers. Never fails the attempt.
    pub(super) async fn consult_advisor(&mut self, purpose: &str, question: &str, context: &str) -> Consultation {
        let Some(advisor) = self.config.advisor.clone() else {
            return self.advisor_refused(purpose, "the profile names no advisor or allows no consultation");
        };
        let grant = match self.count_consultation(purpose).await {
            Ok(grant) => grant,
            // Without a count the limit cannot be kept, so no call is made.
            Err(error) => return self.advisor_refused(purpose, &format!("the consultation could not be counted: {error:#}")),
        };
        if !grant.granted {
            return self.advisor_refused(purpose, &format!("the limit is spent: {} of {} consultations used", grant.used, grant.limit));
        }
        self.advisor_consultations_used = grant.used;
        match ask_advisor(self, &advisor, purpose, question, context).await {
            Ok(text) => {
                let advice = text.trim().to_owned();
                if advice.is_empty() {
                    return self.advisor_refused(purpose, "the advisor answered nothing");
                }
                self.emit(super::HarnessEvent::AdvisorConsulted { purpose: purpose.to_owned(), used: grant.used, limit: grant.limit, advice_chars: advice.chars().count() });
                Consultation::Advice(advice)
            }
            Err(error) => self.advisor_refused(purpose, &format!("the advisor model failed: {error:#}")),
        }
    }

    fn advisor_refused(&self, purpose: &str, reason: &str) -> Consultation {
        self.emit(super::HarnessEvent::AdvisorRefused { purpose: purpose.to_owned(), reason: reason.to_owned() });
        Consultation::Refused(reason.to_owned())
    }

    /// The platform keeps the count (it survives a restart of the Pod) and the limit (the profile's, which
    /// the worker cannot raise). One atomic step: take a consultation if one is left.
    async fn count_consultation(&self, purpose: &str) -> Result<Grant> {
        let client = reqwest::Client::builder().danger_accept_invalid_certs(self.config.tls_insecure).build().context("build platform HTTP client")?;
        let url = format!("{}/repos/{}/agent-runs/{}/advisor-consultations", self.config.platform_url, self.config.repository_id, self.config.agent_run_id);
        let response = client.post(&url).basic_auth("git", Some(&self.config.platform_token)).json(&json!({ "purpose": purpose })).send().await.context("send the consultation count")?;
        let status = response.status();
        if !status.is_success() {
            bail!("platform answered {status}: {}", truncate(&response.text().await.unwrap_or_default()));
        }
        response.json().await.context("read the consultation count")
    }
}

/// One advisor request: no tools, no tool choice, the advisor deployment's own key.
async fn ask_advisor(worker: &mut Worker, advisor: &AdvisorConfig, purpose: &str, question: &str, context: &str) -> Result<String> {
    let adapter = OpenAiCompatibleAdapter::with(advisor.model_url.clone(), advisor.model_id.clone(), advisor.api_key.clone(), ModelToolCallMode::Standard, worker.config.tls_insecure, advisor.request_timeout)?;
    let digest: String = context.chars().take(ADVISOR_CONTEXT_CHARS).collect();
    let messages: Vec<Value> = vec![
        json!({ "role": "system", "content": ADVISOR_SYSTEM }),
        json!({ "role": "user", "content": format!("{question}\n\nContext:\n{digest}") }),
    ];
    let turn = worker.managed_model_turn_for(&adapter, &format!("advisor-{purpose}"), Some(&advisor.deployment_catalog_entity_id), &messages, &[], None).await?;
    Ok(turn.text)
}
