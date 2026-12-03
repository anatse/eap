//! Routes failed reviews and checks back to the durable Agent Run (PT-5).
//!
//! Kafka is deliberately not treated as the history: every relevant
//! delivery is written to `agent_run_feedback_event` with an idempotency key.
//! A redelivery therefore cannot duplicate the fact or repeatedly transition
//! the run. A check is keyed by commit, so events without an explicit MR use
//! the source-branch tip lookup as a compatibility fallback.

use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events;
use common::{Error, RepoId};
use git::GitBackend;
use metadata::{
    AgentRunFeedbackRepository, AgentRunRepository, AgentRunStatus, MergeRequestRepository,
    NewAgentRunFeedbackEvent,
};
use rdkafka::consumer::{Consumer, StreamConsumer};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const DLQ_TOPIC: &str = "agent-run-feedback.dlq";

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    group_id: &str,
    pool: PgPool,
    git_backend: Arc<dyn GitBackend>,
    merge_requests: Arc<dyn MergeRequestRepository>,
    agent_runs: Arc<dyn AgentRunRepository>,
    feedback_events: Arc<dyn AgentRunFeedbackRepository>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "latest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the Agent Run feedback consumer: {e}"));
    consumer
        .subscribe(&[
            events::REVIEW_SUBMITTED_TOPIC,
            events::CHECK_RUN_COMPLETED_TOPIC,
        ])
        .expect("failed to subscribe to review/check feedback topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(
            consumer,
            &brokers,
            DLQ_TOPIC.to_string(),
            MAX_RETRIES,
            move |topic, payload, _attempt| {
                let pool = pool.clone();
                let git_backend = git_backend.clone();
                let merge_requests = merge_requests.clone();
                let agent_runs = agent_runs.clone();
                let feedback_events = feedback_events.clone();
                async move {
                    handle(
                        &topic,
                        &payload,
                        &pool,
                        git_backend.as_ref(),
                        merge_requests.as_ref(),
                        agent_runs.as_ref(),
                        feedback_events.as_ref(),
                    )
                    .await
                }
            },
        )
        .await;
    })
}

async fn handle(
    topic: &str,
    payload: &[u8],
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    merge_requests: &dyn MergeRequestRepository,
    agent_runs: &dyn AgentRunRepository,
    feedback_events: &dyn AgentRunFeedbackRepository,
) -> HandlerOutcome {
    let value: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(value) => value,
        Err(error) => {
            return HandlerOutcome::Poison(format!("invalid feedback event JSON: {error}"))
        }
    };
    if !is_actionable(topic, &value) {
        return HandlerOutcome::Handled;
    }

    let key = event_key(topic, payload);
    let (mut run_ids, merge_request_id, repo_id, sha, context, conclusion) =
        match associated_runs(topic, &value, pool, git_backend, merge_requests).await {
            Ok(value) => value,
            Err(error) => return HandlerOutcome::Retry(error),
        };
    if let Some(run_id) = value
        .get("agent_run_id")
        .and_then(serde_json::Value::as_str)
    {
        let run_id = match Uuid::parse_str(run_id) {
            Ok(run_id) => run_id,
            Err(error) => {
                return HandlerOutcome::Poison(format!(
                    "invalid agent_run_id in feedback event: {error}"
                ))
            }
        };
        run_ids.push(run_id);
        run_ids.sort_unstable();
        run_ids.dedup();
    }
    for run_id in run_ids {
        let inserted = match feedback_events
            .record_if_new(NewAgentRunFeedbackEvent {
                agent_run_id: run_id,
                event_key: key.clone(),
                topic: topic.to_string(),
                merge_request_id,
                repo_id,
                sha: sha.clone(),
                context: context.clone(),
                conclusion: conclusion.clone(),
                payload: value.clone(),
            })
            .await
        {
            Ok(inserted) => inserted,
            Err(error) => {
                return HandlerOutcome::Retry(format!(
                    "failed to persist feedback for run {run_id}: {error}"
                ))
            }
        };
        if inserted.is_none() {
            continue;
        }
        let run = match agent_runs.get(run_id).await {
            Ok(run) => run,
            Err(Error::NotFound(_)) => continue,
            Err(error) => {
                return HandlerOutcome::Retry(format!("failed to read Agent Run {run_id}: {error}"))
            }
        };
        if run.status == AgentRunStatus::Running {
            let summary = feedback_summary(topic, &value);
            if let Err(error) = agent_runs
                .transition(
                    run_id,
                    &run.subject,
                    AgentRunStatus::WaitingFeedback,
                    Some(&summary),
                    None,
                    &metadata::AgentRunUsageReport::default(),
                )
                .await
            {
                tracing::warn!(%error, %run_id, "feedback was recorded but Agent Run status was changed concurrently");
            }
        }
    }
    HandlerOutcome::Handled
}

fn is_actionable(topic: &str, value: &serde_json::Value) -> bool {
    match topic {
        events::REVIEW_SUBMITTED_TOPIC => {
            value.get("state").and_then(serde_json::Value::as_str) == Some("changes_requested")
        }
        events::CHECK_RUN_COMPLETED_TOPIC => matches!(
            value.get("conclusion").and_then(serde_json::Value::as_str),
            Some("failure" | "cancelled" | "timed_out" | "action_required" | "stale")
        ),
        _ => false,
    }
}

async fn associated_runs(
    topic: &str,
    value: &serde_json::Value,
    pool: &PgPool,
    git_backend: &dyn GitBackend,
    _merge_requests: &dyn MergeRequestRepository,
) -> Result<
    (
        Vec<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    String,
> {
    let merge_request_id = value
        .get("mr_id")
        .and_then(serde_json::Value::as_str)
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|e| format!("invalid mr_id in {topic} event: {e}"))?;
    let mr_ids = if let Some(mr_id) = merge_request_id {
        vec![mr_id]
    } else if topic == events::CHECK_RUN_COMPLETED_TOPIC {
        let repo_id = parse_uuid(value, "repo_id")?;
        let sha = value
            .get("sha")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "check feedback event has no sha".to_string())?;
        let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, source_branch FROM merge_request WHERE source_repo_id = $1 AND status = 'open'")
            .bind(repo_id)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("failed to find open MRs for check feedback: {e}"))?;
        let mut matches = Vec::new();
        for (mr_id, source_branch) in rows {
            let refs = git_backend
                .list_refs(RepoId::new(repo_id))
                .await
                .map_err(|e| format!("failed to list refs for check feedback: {e}"))?;
            let expected = format!("refs/heads/{source_branch}");
            if refs
                .iter()
                .find(|r| r.name == expected)
                .map(|r| r.target.as_str())
                == Some(sha)
            {
                matches.push(mr_id);
            }
        }
        matches
    } else {
        Vec::new()
    };

    let mut run_ids = Vec::new();
    for mr_id in &mr_ids {
        let ids: Vec<Uuid> = sqlx::query_scalar("SELECT DISTINCT agent_run_id FROM agent_provenance WHERE merge_request_id = $1 AND agent_run_id IS NOT NULL")
            .bind(mr_id)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("failed to find Agent Runs for MR {mr_id}: {e}"))?;
        run_ids.extend(ids);
    }
    run_ids.sort_unstable();
    run_ids.dedup();
    let repo_id = value
        .get("repo_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|v| Uuid::parse_str(v).ok());
    let sha = value
        .get("sha")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let context = value
        .get("context")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let conclusion = value
        .get("conclusion")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Ok((
        run_ids,
        mr_ids.first().copied(),
        repo_id,
        sha,
        context,
        conclusion,
    ))
}

fn parse_uuid(value: &serde_json::Value, field: &str) -> Result<Uuid, String> {
    let raw = value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("feedback event has no {field}"))?;
    Uuid::parse_str(raw).map_err(|e| format!("invalid {field} in feedback event: {e}"))
}

fn event_key(topic: &str, payload: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(topic.as_bytes());
    digest.update([0]);
    digest.update(payload);
    format!(
        "sha256:{}",
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

fn feedback_summary(topic: &str, value: &serde_json::Value) -> String {
    if topic == events::REVIEW_SUBMITTED_TOPIC {
        format!(
            "review requested changes on MR {}",
            value
                .get("mr_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
        )
    } else {
        format!(
            "check {} failed on {}",
            value
                .get("context")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown"),
            value
                .get("sha")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::{event_key, is_actionable};
    use crate::events;

    #[test]
    fn duplicate_delivery_has_a_stable_key() {
        assert_eq!(
            event_key("check-run-completed", br#"{"sha":"abc"}"#),
            event_key("check-run-completed", br#"{"sha":"abc"}"#)
        );
        assert_ne!(
            event_key("check-run-completed", br#"{"sha":"abc"}"#),
            event_key("review-submitted", br#"{"sha":"abc"}"#)
        );
    }

    #[test]
    fn only_corrective_feedback_is_actionable() {
        assert!(is_actionable(
            events::REVIEW_SUBMITTED_TOPIC,
            &serde_json::json!({"state":"changes_requested"})
        ));
        assert!(!is_actionable(
            events::REVIEW_SUBMITTED_TOPIC,
            &serde_json::json!({"state":"approved"})
        ));
        assert!(is_actionable(
            events::CHECK_RUN_COMPLETED_TOPIC,
            &serde_json::json!({"conclusion":"failure"})
        ));
        assert!(!is_actionable(
            events::CHECK_RUN_COMPLETED_TOPIC,
            &serde_json::json!({"conclusion":"success"})
        ));
    }
}
