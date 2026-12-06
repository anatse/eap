//! Automatic validation for repositories that enable `validation_autostart`. Opening an MR starts `agent/validate` for the source
//! tip. A push to the source branch of an open MR starts validation for the new tip and stops older runs of the branch.
//!
//! Decisions of the user (2026-11-13): the image is a field of the setting; every open merge request counts, a draft too (agent merge
//! requests are drafts almost all their life); a new push cancels the older run of the branch and starts a new one; making
//! `agent/validate` a required context of the target branch is a separate, later change.
//!
//! **Same-repository merge requests only.** A merge request from a fork would have the fork's tip validated under the target's
//! setting, with a clone of another repository: the same scope limit `verify_trigger` names, for the same reason.
//!
//! **Whose standing does the sandbox credential carry?** The merge request's author, as in `verify_trigger`: no person is behind a
//! push event, and the author already needed read access to open the merge request. If that standing is gone, the clone in the sandbox
//! fails and the run shows as a failed `agent/validate`.
//!
//! **Shared group, `latest` offset.** One run per push event, never one per node; and a new consumer group does not replay the history
//! of the topic as a flood of validations for pushes of long ago (the reasoning `verify_trigger` gives).
//!
//! **A redelivered event starts nothing twice.** The idempotency key is stable for a branch and the reservation also carries the sha,
//! so a redelivery finds the execution it already made.
//!
//! **Not retried:** a refusal of the admission (the image is not on the allowlist, `.platform/tasks.yaml` declares nothing, the author
//! already has [`agentgw::AUTOMATIC_VALIDATION_MAX_ACTIVE`] automatic runs) is logged and the event is done; a failure of the platform
//! itself is retried.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, MergeRequestOpened, RepositoryUpdated};
use crate::state::AppState;
use async_trait::async_trait;
use common::RepoId;
use metadata::{CheckConclusion, CheckStatus};
use metadata::{MergeRequestStatus, PostgresValidationAutostartRepository};
use rdkafka::consumer::{Consumer, StreamConsumer};
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const AUTOSTART_DLQ_TOPIC: &str = "validation-autostart-trigger.dlq";

/// Why a start did not happen. `retryable` is true for a failure of the platform, false for a refusal that repeating cannot change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StartFailure {
    pub retryable: bool,
    pub message: String,
}

/// What the trigger needs of the gateway, so the trigger is tested without one.
#[async_trait]
pub(crate) trait AutomaticStarter: Send + Sync {
    async fn start(&self, repo_id: RepoId, sha: &str, image: &str, subject: &str, idempotency_key: &str) -> Result<agentgw::AutomaticValidationStart, StartFailure>;
}

#[async_trait]
impl AutomaticStarter for agentgw::AgentGateway {
    async fn start(&self, repo_id: RepoId, sha: &str, image: &str, subject: &str, idempotency_key: &str) -> Result<agentgw::AutomaticValidationStart, StartFailure> {
        let sha = common::Oid::new(sha.to_owned()).map_err(|error| StartFailure { retryable: false, message: format!("the pushed sha is not an object id: {error}") })?;
        self.start_automatic_validation(repo_id, sha, image, subject, idempotency_key).await.map_err(|error| StartFailure {
            // -32600 invalid request and -32602 invalid params are a refusal of the admission; anything else is the platform failing.
            retryable: !(error.code.0 == -32600 || error.code.0 == -32602),
            message: error.message.to_string(),
        })
    }
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning.
pub fn spawn_consumer(brokers: &str, state: AppState, gateway: agentgw::AgentGateway) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "validation-autostart-trigger")
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the validation-autostart-trigger consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC, events::MERGE_REQUEST_OPENED_TOPIC]).expect("failed to subscribe to automatic validation topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, AUTOSTART_DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, _attempt| {
            let state = state.clone();
            let gateway = gateway.clone();
            async move { handle(&state, &gateway, &topic, &payload).await }
        })
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

/// Both events for the same branch and SHA share a validation reservation.
pub(crate) fn idempotency_key(branch: &str) -> String {
    format!("autostart:{branch}")
}

pub(crate) async fn handle(state: &AppState, starter: &dyn AutomaticStarter, topic: &str, payload: &[u8]) -> HandlerOutcome {
    let (repo, branch, pushed_sha) = match topic {
        events::REPOSITORY_UPDATED_TOPIC => {
            let event: RepositoryUpdated = match serde_json::from_slice(payload) {
                Ok(event) => event,
                Err(error) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {error}")),
            };
            let Some(branch) = event.r#ref.strip_prefix("refs/heads/") else {
                return HandlerOutcome::Handled;
            };
            if is_deletion(&event.new) {
                return HandlerOutcome::Handled;
            }
            (event.repo, branch.to_owned(), Some(event.new))
        }
        events::MERGE_REQUEST_OPENED_TOPIC => {
            let event: MergeRequestOpened = match serde_json::from_slice(payload) {
                Ok(event) => event,
                Err(error) => return HandlerOutcome::Poison(format!("malformed MergeRequestOpened payload: {error}")),
            };
            if event.source_repo_id != event.target_repo_id {
                return HandlerOutcome::Handled;
            }
            (event.source_repo_id, event.source_branch, None)
        }
        _ => return HandlerOutcome::Poison(format!("unexpected automatic validation topic: {topic}")),
    };
    let Ok(repo_uuid) = Uuid::parse_str(&repo) else {
        return HandlerOutcome::Poison(format!("automatic validation repository is not a UUID: {repo}"));
    };
    let repo_id = RepoId::new(repo_uuid);

    // The cheap check first: most pushes are to repositories that never opted in.
    let setting = match PostgresValidationAutostartRepository::new(state.db_pool.clone()).get(repo_id).await {
        Ok(setting) => setting,
        Err(error) => return HandlerOutcome::Retry(format!("failed to read the validation autostart setting of repo {repo_id}: {error}")),
    };
    let (true, Some(image)) = (setting.enabled, setting.image) else {
        return HandlerOutcome::Handled;
    };

    let open = match state.merge_requests.find_open_by_source(repo_id, &branch).await {
        Ok(open) => open,
        Err(error) => return HandlerOutcome::Retry(format!("failed to look up the open merge requests of {branch:?} in repo {repo_id}: {error}")),
    };
    let Some(mr) = open.into_iter().find(|mr| mr.status == MergeRequestStatus::Open && mr.source_repo_id == repo_id && mr.target_repo_id == repo_id) else {
        return HandlerOutcome::Handled; // no open merge request of this repository: nobody to show a result to
    };

    let tip = match crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, &branch).await {
        Ok(tip) => tip.to_string(),
        Err(common::Error::InvalidInput(_)) => return HandlerOutcome::Handled, // source branch is gone
        Err(error) => return HandlerOutcome::Retry(format!("failed to resolve the automatic validation tip of {branch:?}: {error}")),
    };
    if let Some(pushed_sha) = pushed_sha {
        // An older push can arrive after the open event has already started validation for the new tip.
        if pushed_sha != tip {
            return HandlerOutcome::Handled;
        }
        crate::validation_executions::stop_validations_of_merge_request_except(state, &mr, Some(&tip)).await;
    }

    match starter.start(repo_id, &tip, &image, &mr.author_subject, &idempotency_key(&branch)).await {
        Ok(started) => {
            tracing::info!(%repo_id, branch, sha = %tip, execution_id = %started.execution_id, created = started.created, "automatic validation started");
            HandlerOutcome::Handled
        }
        Err(failure) if failure.retryable => HandlerOutcome::Retry(format!("failed to start the automatic validation of {branch:?} in repo {repo_id}: {}", failure.message)),
        Err(failure) => {
            tracing::warn!(%repo_id, branch, sha = %tip, reason = %failure.message, "automatic validation was refused");
            record_refusal(state, repo_id, &tip, &failure.message).await;
            HandlerOutcome::Handled
        }
    }
}

/// A refused start used to be a line in the server log. The commit now carries a completed `agent/validate` Check Run that says it was not
/// started and why, so the merge request shows it. The conclusion is `neutral`, never `success`: nothing was validated, and a later
/// required `agent/validate` context must not read this as a pass.
async fn record_refusal(state: &AppState, repo_id: RepoId, sha: &str, reason: &str) {
    let Ok(oid) = common::Oid::new(sha.to_owned()) else { return };
    if let Err(error) = state.check_runs.upsert_check_run(
        repo_id, &oid, "agent/validate", CheckStatus::Completed, Some(CheckConclusion::Neutral),
        serde_json::json!({"stage": "not_started", "reason": reason}), None, &[],
    ).await {
        tracing::warn!(%error, %repo_id, sha, "failed to record the refusal of an automatic validation as a Check Run");
    }
}
