//! Push trigger for the Phase 9f `spec/traceability` check run.
//!
//! It follows the existing architecture-conformance audience rule: check a
//! default branch or a branch with an open MR, and skip repositories that
//! have no `repository_change` rows.

use crate::dlq::{HandlerOutcome, run_with_dlq};
use crate::events::{self, RepositoryUpdated};
use crate::indexer::is_default_branch;
use crate::spec_traceability::{TraceabilityDeps, run_and_publish};
use common::{Oid, RepoId};
use metadata::MergeRequestRepository;
use rdkafka::consumer::{Consumer, StreamConsumer};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const MAX_RETRIES: u32 = 5;
const TRACEABILITY_TRIGGER_DLQ_TOPIC: &str = "spec-traceability-trigger.dlq";

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn spawn_consumer(
    brokers: &str,
    pool: PgPool,
    deps: TraceabilityDeps,
    merge_requests: Arc<dyn MergeRequestRepository>,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", "spec-traceability-trigger")
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the spec-traceability trigger consumer: {e}"));
    consumer
        .subscribe(&[events::REPOSITORY_UPDATED_TOPIC])
        .expect("failed to subscribe to repository-updated for spec traceability");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(
            consumer,
            &brokers,
            TRACEABILITY_TRIGGER_DLQ_TOPIC.to_string(),
            MAX_RETRIES,
            move |_topic, payload, _attempt| {
                let pool = pool.clone();
                let deps = deps.clone();
                let merge_requests = merge_requests.clone();
                async move { handle(&pool, &deps, merge_requests.as_ref(), &payload).await }
            },
        )
        .await;
    })
}

fn is_deletion(oid: &str) -> bool {
    oid.chars().all(|character| character == '0')
}

async fn handle(
    pool: &PgPool,
    deps: &TraceabilityDeps,
    merge_requests: &dyn MergeRequestRepository,
    payload: &[u8],
) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(event) => event,
        Err(error) => {
            return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {error}"));
        }
    };
    let Some(branch) = event.r#ref.strip_prefix("refs/heads/") else {
        return HandlerOutcome::Handled;
    };
    if is_deletion(&event.new) {
        return HandlerOutcome::Handled;
    }
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!(
            "RepositoryUpdated.repo is not a UUID: {}",
            event.repo
        ));
    };
    let repo_id = RepoId::new(repo_uuid);
    let has_changes: bool = match sqlx::query_scalar(
        // `spec_change_id IS NOT NULL` excludes the standing `operations`
        // change (`agent-writes-carry-their-trace`): a repository that
        // only has one has no spec traceability to run.
        "SELECT EXISTS(SELECT 1 FROM repository_change WHERE repo_id = $1 AND spec_change_id IS NOT NULL)",
    )
    .bind(repo_id.as_uuid())
    .fetch_one(pool)
    .await
    {
        Ok(value) => value,
        Err(error) => {
            return HandlerOutcome::Retry(format!(
                "failed to check repository changes for {repo_id}: {error}"
            ));
        }
    };
    if !has_changes {
        return HandlerOutcome::Handled;
    }

    let has_audience =
        match is_default_branch(deps.git_backend.as_ref(), repo_id, &event.r#ref).await {
            Ok(true) => true,
            Ok(false) => match merge_requests.find_open_by_source(repo_id, branch).await {
                Ok(open_mrs) => !open_mrs.is_empty(),
                Err(error) => {
                    return HandlerOutcome::Retry(format!(
                        "failed to look up open MRs for {branch:?}: {error}"
                    ));
                }
            },
            Err(error) => {
                return HandlerOutcome::Retry(format!(
                    "failed to resolve the default branch for {repo_id}: {error}"
                ));
            }
        };
    if !has_audience {
        return HandlerOutcome::Handled;
    }

    let sha = match Oid::new(event.new) {
        Ok(sha) => sha,
        Err(error) => {
            return HandlerOutcome::Poison(format!(
                "RepositoryUpdated.new is not a valid commit SHA: {error}"
            ));
        }
    };
    match run_and_publish(deps, repo_id, &sha, branch).await {
        Ok(_) => HandlerOutcome::Handled,
        Err(error) => HandlerOutcome::Retry(format!(
            "spec traceability check failed for {repo_id}@{sha}: {error}"
        )),
    }
}
