//! `.platform/verify.yaml` + automatic triggering on MR open (NF-24,
//! `tasks/new_features_plan.md` §3.2, hard-ordered after `NF-1`/`NF-2`/
//! `NF-6`/`NF-18`, all `DONE`) — a real Kafka consumer, the first
//! non-MCP-tool caller of `crates/agentgw::AgentGateway::run_validation`
//! (NF-24 itself extracted that function out of the `validate_proposed_change`
//! MCP tool for exactly this reason: this consumer shares the *same*
//! image-allowlist enforcement, never a hand-copied second check that
//! could drift — see that function's own doc, and NF-1's module comment
//! on `AgentGateway` for why a naive automatic trigger reimplementing
//! its own allowlist check would be a real regression, not a convenience).
//!
//! **Config is read from the *target* repo's own tip, never the
//! source** — the same trust boundary `apps/server::merge_requests::
//! read_codeowners` already established for `CODEOWNERS` (`GET .../codeowners`'s
//! own module doc), for the identical reason: a policy/config file that
//! decides what container image and command run against a Kata-isolated
//! sandbox must be controlled by the repo the MR targets, never
//! overridable by an untrusted contributor's own source branch (a fork,
//! or any branch in the same repo). A repo with no `.platform/verify.yaml`
//! at its target tip gets no automatic verification at all — real,
//! deliberate opt-in, not a default-on surprise.
//!
//! **Whose standing does the triggered job's ephemeral credential
//! carry?** There is no human/agent caller behind an automatic trigger
//! — no `Claims` to authenticate. This consumer mints the ephemeral,
//! repo-scoped sandbox PAT (`AgentGateway::run_validation`'s own `subject`
//! param) under the MR's own `author_subject` — the same real standing
//! that subject already needed (at least `Action::Read` on both repos)
//! to open the MR in the first place, and the only standing the job's
//! own read-only git clone genuinely needs (it never pushes). If that
//! subject's standing has since been revoked, the sandbox's own `git
//! clone` fails with a real 403 — a safe failure mode, not a security
//! bypass, and it shows up as a real failed `agent/validate` check run
//! like any other job failure.
//!
//! **Drafts are skipped, and so are cross-fork MRs — both named,
//! deliberate scope limits, not oversights.** A draft is explicitly
//! "not yet ready for review" (`open_merge_request`'s own doc); running
//! CI against work-in-progress would burn real sandbox capacity for no
//! real signal yet. A cross-fork MR (`source_repo_id != target_repo_id`)
//! would need the same real `import_ref` step `merge`/`get_diff` already
//! use — genuinely more plumbing than this task's own scope covers; a
//! human/agent caller can still validate a fork's own branch directly by
//! calling `validate_proposed_change` with `repo_id = source_repo_id`.
//!
//! **`merge-request-updated` is over-inclusive, honestly.** Its own
//! payload (`events::MergeRequestUpdated`) carries only `mr_id`/`repo_id`/
//! `status` — no way to tell "just marked ready" apart from "title was
//! edited" from the event alone. This consumer re-fetches the real MR
//! row on every `status = "open"` update and re-triggers whenever the
//! *current* state is `open` and not a draft — correctly catches the
//! real "just became ready" case, but also re-triggers on a plain title/
//! description edit of an already-ready MR. Wasteful (an extra sandbox
//! run against an unchanged source tip), not incorrect: `upsert_check_run`
//! is a real upsert on `(repo_id, sha, context)`, so re-validating the
//! same unchanged sha just re-writes the same real check run in place.
//!
//! **Shared `group.id` (`"verify-trigger"`), not per-node** — a
//! validation job must run *exactly once* per real MR event, never once
//! per cluster node (every node independently triggering its own k8s Job
//! for the same MR would be a real, visible bug: duplicate sandbox runs,
//! duplicate check-run writes racing each other). Same reasoning
//! `audit::spawn_consumer`'s own doc gives for its own shared group.
//!
//! **`auto.offset.reset = "latest"`, not `"earliest"`** — the same real,
//! named scope limit `search_indexer`'s own module doc documents at
//! length for the identical reason: a fresh group id replaying this
//! broker's entire historical `merge-request-opened`/`-updated` backlog
//! on first boot would trigger a flood of validation jobs for MRs opened
//! long ago, many against repositories/branches that no longer exist.
//! This consumer only reacts to real MR activity from its own first boot
//! forward.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events;
use crate::merge_requests::resolve_branch_tip;
use agentgw::{validation_target_url, AgentGateway, ProvenanceMeta};
use auth::pat::TokenKind;
use common::{Error, Oid, RepoId};
use git::GitBackend;
use metadata::{CheckConclusion, CheckRunRepository, CheckStatus, MergeRequestRepository, MergeRequestStatus};
use rdkafka::consumer::{Consumer, StreamConsumer};
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const VERIFY_TRIGGER_DLQ_TOPIC: &str = "verify-trigger.dlq";
/// The one config location this task's own DoD names — a single fixed
/// path, not a location list like `CODEOWNERS`'s own lookup order (no
/// precedent anywhere in this codebase for `.platform/verify.yaml`
/// living anywhere else).
const VERIFY_CONFIG_PATH: &str = ".platform/verify.yaml";
/// Same context `AgentGateway::run_validation` itself writes to
/// (`"agent/validate"`) — deliberately, not a second context: both this
/// consumer's own early-failure path (a malformed/disallowed config) and
/// `run_validation`'s own outcome recording upsert on `(repo_id, sha,
/// context)`, so whichever one runs for a given sha is the one real
/// check-run row a caller sees, never two competing rows for the same
/// commit.
const VERIFY_CHECK_CONTEXT: &str = "agent/validate";

#[derive(Debug, serde::Deserialize)]
struct VerifyConfig {
    image: String,
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

/// `agent_gateway` is a real, already-constructed `AgentGateway` — cheap
/// to clone (see that struct's own doc), built once in `main()` the same
/// way the `/mcp` route's own is, and handed here so this consumer calls
/// the *exact* same `run_validation` the MCP tool does, not a
/// reimplementation.
///
/// `group_id` is a real parameter, not a literal baked in here — same
/// shape `audit::spawn_consumer` already uses, and for the identical
/// reason: real production always passes the literal `"verify-trigger"`
/// (`main()`'s own call), so every real cluster node shares one group as
/// designed, but a `#[cfg(test)]` caller passes its own per-test-unique
/// id instead. A shared literal in tests is a real, previously-diagnosed
/// bug elsewhere in this codebase (`audit::spawn_consumer`'s own doc
/// tells the story) — every parallel test that joined an identical
/// hardcoded group name competed with every other one for a
/// single-partition topic's own assignment, each rebalance a real chance
/// to miss the one message that test was waiting for.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    group_id: &str,
    git_backend: Arc<dyn GitBackend>,
    merge_requests: Arc<dyn MergeRequestRepository>,
    check_runs: Arc<dyn CheckRunRepository>,
    agent_gateway: AgentGateway,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the verify-trigger consumer: {e}"));
    consumer
        .subscribe(&[events::MERGE_REQUEST_OPENED_TOPIC, events::MERGE_REQUEST_UPDATED_TOPIC])
        .expect("failed to subscribe to the merge-request-opened/merge-request-updated topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, VERIFY_TRIGGER_DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, _attempt| {
            let git_backend = git_backend.clone();
            let merge_requests = merge_requests.clone();
            let check_runs = check_runs.clone();
            let agent_gateway = agent_gateway.clone();
            async move { handle(&topic, &payload, git_backend.as_ref(), merge_requests.as_ref(), check_runs.as_ref(), &agent_gateway).await }
        })
        .await;
    })
}

async fn handle(topic: &str, payload: &[u8], git_backend: &dyn GitBackend, merge_requests: &dyn MergeRequestRepository, check_runs: &dyn CheckRunRepository, agent_gateway: &AgentGateway) -> HandlerOutcome {
    let mr_id = match parse_mr_id(topic, payload) {
        Ok(Some(id)) => id,
        Ok(None) => return HandlerOutcome::Handled,
        Err(e) => return e,
    };

    let mr = match merge_requests.get(mr_id).await {
        Ok(mr) => mr,
        // A real, if narrow, race: the event fired, but by the time this
        // consumer catches up the MR row is already gone (this codebase
        // has no MR-delete feature today, but `NotFound` is the honest
        // response regardless of why). Nothing to trigger.
        Err(Error::NotFound(_)) => return HandlerOutcome::Handled,
        Err(e) => return HandlerOutcome::Retry(format!("failed to fetch merge request {mr_id}: {e}")),
    };

    if mr.status != MergeRequestStatus::Open || mr.is_draft {
        return HandlerOutcome::Handled;
    }
    if mr.source_repo_id != mr.target_repo_id {
        tracing::info!(mr_id = %mr_id, "NF-24: skipping automatic verification for a cross-fork MR (not yet supported)");
        return HandlerOutcome::Handled;
    }

    let target_tip = match resolve_branch_tip(git_backend, mr.target_repo_id, &mr.target_branch).await {
        Ok(oid) => oid,
        Err(e) => return HandlerOutcome::Retry(format!("failed to resolve the target branch tip for merge request {mr_id}: {e}")),
    };

    let config_bytes = match git_backend.read_blob_at_path(mr.target_repo_id, target_tip, VERIFY_CONFIG_PATH).await {
        Ok(bytes) => bytes,
        Err(e) => return HandlerOutcome::Retry(format!("failed to read {VERIFY_CONFIG_PATH} for merge request {mr_id}: {e}")),
    };
    let Some(config_bytes) = config_bytes else {
        // No config -- no automatic verification desired for this repo.
        return HandlerOutcome::Handled;
    };

    let source_tip = match resolve_branch_tip(git_backend, mr.source_repo_id, &mr.source_branch).await {
        Ok(oid) => oid,
        Err(e) => return HandlerOutcome::Retry(format!("failed to resolve the source branch tip for merge request {mr_id}: {e}")),
    };

    let config: VerifyConfig = match serde_yaml::from_slice(&config_bytes) {
        Ok(c) => c,
        Err(e) => {
            post_failure_check_run(check_runs, mr.target_repo_id, &source_tip, &format!("malformed {VERIFY_CONFIG_PATH}: {e}")).await;
            return HandlerOutcome::Handled;
        }
    };

    let meta = ProvenanceMeta::default();
    let action = "validate_proposed_change (auto: verify.yaml)";
    if let Err(e) = agent_gateway
        .run_validation(mr.target_repo_id, source_tip.clone(), &config.image, &config.command, config.timeout_seconds, &mr.author_subject, TokenKind::Agent, action, &meta)
        .await
    {
        // `run_validation` itself already writes a real check run for
        // every outcome it reaches the job-running step for -- this only
        // fires for its own early, pre-job checks (a disallowed image,
        // an empty command, a concurrency-slot conflict), none of which
        // have a caller around to see the error response the MCP tool's
        // own callers get. A check run is the only real feedback surface
        // an automatic trigger has -- this task's own DoD is explicit
        // that a disallowed image must fail the check run, not vanish
        // into a log line no one reads.
        post_failure_check_run(check_runs, mr.target_repo_id, &source_tip, &e.to_string()).await;
    }
    HandlerOutcome::Handled
}

/// `Ok(Some(mr_id))` to proceed, `Ok(None)` for a real, uninteresting
/// no-op (an update whose current `status` isn't `open`), `Err` for a
/// malformed payload this consumer can never make sense of.
fn parse_mr_id(topic: &str, payload: &[u8]) -> Result<Option<Uuid>, HandlerOutcome> {
    if topic == events::MERGE_REQUEST_OPENED_TOPIC {
        let event: events::MergeRequestOpened = serde_json::from_slice(payload).map_err(|e| HandlerOutcome::Poison(format!("malformed MergeRequestOpened payload: {e}")))?;
        Uuid::parse_str(&event.mr_id).map(Some).map_err(|_| HandlerOutcome::Poison(format!("MergeRequestOpened.mr_id is not a UUID: {}", event.mr_id)))
    } else if topic == events::MERGE_REQUEST_UPDATED_TOPIC {
        let event: events::MergeRequestUpdated = serde_json::from_slice(payload).map_err(|e| HandlerOutcome::Poison(format!("malformed MergeRequestUpdated payload: {e}")))?;
        if event.status != "open" {
            return Ok(None);
        }
        Uuid::parse_str(&event.mr_id).map(Some).map_err(|_| HandlerOutcome::Poison(format!("MergeRequestUpdated.mr_id is not a UUID: {}", event.mr_id)))
    } else {
        Err(HandlerOutcome::Poison(format!("verify-trigger consumer received an unexpected topic {topic:?}")))
    }
}

async fn post_failure_check_run(check_runs: &dyn CheckRunRepository, repo_id: RepoId, sha: &Oid, message: &str) {
    let target_url = validation_target_url(repo_id, sha);
    if let Err(e) = check_runs.upsert_check_run(repo_id, sha, VERIFY_CHECK_CONTEXT, CheckStatus::Completed, Some(CheckConclusion::Failure), serde_json::json!({ "error": message }), Some(&target_url), &[]).await {
        tracing::error!(error = %e, repo_id = %repo_id, sha = %sha, "NF-24: failed to record the agent/validate failure check run");
    }
}
