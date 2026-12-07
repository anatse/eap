//! `managed-mr-ai-review` task 2.3: the drain that turns a queued `ai_review_run` into a published
//! summary.
//!
//! v1 executes a reviewer through the model gateway, not through a controller Job: the rule's
//! model, focus and skills go into the prompt and the gateway accounts the call. This was chosen
//! explicitly (D6 keeps the managed-role path for a later adapter); the executor boundary is
//! [`AiReviewExecutor`], so that adapter replaces this one without touching the pipeline.
//!
//! The drain claims one run (`queued`, or a crashed `running`), re-reads the live merge request
//! before spending any model call, runs the pipeline under its 10-minute/token-budget limits,
//! validates the findings against the real diff and publishes through the 2.1 gate. A refusal
//! (marker gone, head moved, closed) cancels the run; a pipeline failure fails it; neither leaves a
//! comment.

use crate::ai_review_check::{self, Identity};
use crate::ai_review_findings::validate_and_reject;
use crate::ai_review_pipeline::{
    AiReviewExecutionError, AiReviewExecutor, AiReviewFailure, AiReviewLimits, AiReviewSubject,
    run_review,
};
use crate::ai_review_publish::{AiReviewPublishDeps, AiReviewPublishOutcome, publish_review};
use crate::ai_review_trigger::title_carries_marker;
use crate::merge_requests::resolve_branch_tip;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use common::{Error, RepoId};
use git::{DiffLineKind, GitBackend, TreeDiff};
use metadata::ai_review_policy::resolve_deployment;
use metadata::dyn_system_param::{
    AI_REVIEW_DEPLOYMENT_SLOT_LEASE_DEFAULT, AI_REVIEW_DEPLOYMENT_SLOT_LEASE_SECONDS,
    AI_REVIEW_QUEUE_POLL_INTERVAL_DEFAULT, AI_REVIEW_QUEUE_POLL_INTERVAL_SECONDS,
    AI_REVIEW_QUEUE_RETRY_BASE_DEFAULT, AI_REVIEW_QUEUE_RETRY_BASE_SECONDS,
    AI_REVIEW_QUEUE_RETRY_LIMIT, AI_REVIEW_QUEUE_RETRY_LIMIT_DEFAULT,
    AI_REVIEW_QUEUE_RETRY_MAX_DEFAULT, AI_REVIEW_QUEUE_RETRY_MAX_SECONDS,
    AI_REVIEW_QUEUE_STALE_RUN_DEFAULT, AI_REVIEW_QUEUE_STALE_RUN_SECONDS,
    AI_REVIEW_RUN_MAX_DURATION_DEFAULT, AI_REVIEW_RUN_MAX_DURATION_SECONDS, DynSystemParams,
};
use metadata::{
    AgentTaskPriority, AgentTaskRepository, AgentTaskStatus, AiReviewDeploymentSlot,
    AiReviewFollowUpRepository, AiReviewProcess, AiReviewProcessTask, AiReviewProcessTaskKind,
    AiReviewProcessTaskRepository, AiReviewRuleRepository, AiReviewRun, AiReviewRunState,
    AiReviewSequenceMode, AiReviewSummaryRepository, AiReviewTriggerMode,
    BranchProtectionRepository, CheckRunRepository, CommitCommentRepository,
    MergeRequestRepository, MergeRequestStatus, PostgresAiReviewFollowUpRepository,
    PostgresAiReviewProcessTaskRepository, PostgresAiReviewRuleRepository,
    PostgresAiReviewSummaryRepository,
};
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;

/// The rendered diff handed to the reviewers; the token budget refuses an oversized one before any
/// call, this only keeps the render itself bounded.
const DIFF_MAX_CHARS: usize = 200_000;

#[derive(Clone, Copy)]
struct AiReviewQueueSettings {
    poll_interval_seconds: i32,
    stale_run_seconds: i32,
    retry_limit: i32,
    retry_base_seconds: i32,
    retry_max_seconds: i32,
    slot_lease_seconds: i32,
    max_run_duration_seconds: i32,
}

async fn queue_settings(pool: &PgPool) -> AiReviewQueueSettings {
    let params = DynSystemParams::new(pool.clone());
    AiReviewQueueSettings {
        poll_interval_seconds: params
            .registered_integer(AI_REVIEW_QUEUE_POLL_INTERVAL_SECONDS)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_QUEUE_POLL_INTERVAL_DEFAULT).unwrap_or_default()
            }),
        stale_run_seconds: params
            .registered_integer(AI_REVIEW_QUEUE_STALE_RUN_SECONDS)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_QUEUE_STALE_RUN_DEFAULT).unwrap_or_default()
            }),
        retry_limit: params
            .registered_integer(AI_REVIEW_QUEUE_RETRY_LIMIT)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_QUEUE_RETRY_LIMIT_DEFAULT).unwrap_or_default()
            }),
        retry_base_seconds: params
            .registered_integer(AI_REVIEW_QUEUE_RETRY_BASE_SECONDS)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_QUEUE_RETRY_BASE_DEFAULT).unwrap_or_default()
            }),
        retry_max_seconds: params
            .registered_integer(AI_REVIEW_QUEUE_RETRY_MAX_SECONDS)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_QUEUE_RETRY_MAX_DEFAULT).unwrap_or_default()
            }),
        slot_lease_seconds: params
            .registered_integer(AI_REVIEW_DEPLOYMENT_SLOT_LEASE_SECONDS)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_DEPLOYMENT_SLOT_LEASE_DEFAULT).unwrap_or_default()
            }),
        max_run_duration_seconds: params
            .registered_integer(AI_REVIEW_RUN_MAX_DURATION_SECONDS)
            .await
            .unwrap_or_else(|| {
                i32::try_from(AI_REVIEW_RUN_MAX_DURATION_DEFAULT).unwrap_or_default()
            }),
    }
}

/// The model gateway as an [`AiReviewExecutor`]: one non-streaming OpenAI-compatible request, the
/// service token, and the gateway's own admission/accounting in front of the provider.
pub(crate) struct GatewayAiReviewExecutor {
    client: reqwest::Client,
    base_url: String,
    service_token: String,
    pool: PgPool,
    runs: PostgresAiReviewRuleRepository,
}

impl GatewayAiReviewExecutor {
    pub(crate) fn new(
        base_url: impl Into<String>,
        service_token: impl Into<String>,
        pool: PgPool,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            service_token: service_token.into(),
            runs: PostgresAiReviewRuleRepository::new(pool.clone()),
            pool,
        }
    }
}

#[async_trait]
impl AiReviewExecutor for GatewayAiReviewExecutor {
    async fn authorize(&self, repo_id: RepoId, model: &str) -> Result<(), String> {
        resolve_deployment(&self.pool, repo_id, model, None)
            .await
            .map(|_| ())
    }

    async fn execute(
        &self,
        run_id: uuid::Uuid,
        repo_id: RepoId,
        request: &Value,
        redacted_values: usize,
    ) -> Result<String, AiReviewExecutionError> {
        let model = request["model"].as_str().unwrap_or_default();
        let (deployment_id, provider_id, data_residency) =
            resolve_deployment(&self.pool, repo_id, model, None)
                .await
                .map_err(AiReviewExecutionError::permanent)?;
        let deployment_body: Option<Value> = sqlx::query_scalar(
            "SELECT version.body FROM catalog_entity entity \
             JOIN catalog_entity_version version ON version.entity_id = entity.id AND version.version = entity.current_version \
             WHERE entity.id = $1 AND entity.kind = 'deployment'",
        )
        .bind(deployment_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| AiReviewExecutionError::temporary(format!("failed to read deployment concurrency: {error}"), None))?;
        let max_concurrency = deployment_body
            .as_ref()
            .and_then(|body| body.get("max_concurrency"))
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                AiReviewExecutionError::permanent("deployment has no valid max_concurrency")
            })?;
        let settings = queue_settings(&self.pool).await;
        let lease_seconds = settings
            .slot_lease_seconds
            .max(settings.max_run_duration_seconds);
        let slot_id = match self
            .runs
            .acquire_deployment_slot(deployment_id, run_id, max_concurrency, lease_seconds)
            .await
            .map_err(|error| AiReviewExecutionError::temporary(error.to_string(), None))?
        {
            AiReviewDeploymentSlot::Acquired(slot_id) => slot_id,
            AiReviewDeploymentSlot::Busy(retry_at) => {
                return Err(AiReviewExecutionError::deferred(
                    "deployment concurrency limit reached",
                    retry_at,
                ));
            }
        };
        let audit_payload = serde_json::json!({
            "run_id": run_id,
            "repo_id": repo_id.as_uuid(),
            "deployment_id": deployment_id,
            "provider_id": provider_id,
            "data_residency": data_residency,
            "redacted_values": redacted_values,
        });
        let result = async {
        sqlx::query("INSERT INTO audit_event (event_type, payload) VALUES ('managed-review-model-call', $1)")
            .bind(audit_payload)
            .execute(&self.pool)
            .await
            .map_err(|error| AiReviewExecutionError::temporary(format!("the model-call audit could not be recorded; refusing the provider request: {error}"), None))?;
        let origin = "ai_review";
        let operation_id = uuid::Uuid::new_v4();
        let response = self
            .client
            .post(format!("{}/v1/deployments/{deployment_id}/diagnostics/{operation_id}/{origin}/chat/completions", self.base_url))
            .bearer_auth(&self.service_token)
            .json(request)
            .send()
            .await
            .map_err(|error| AiReviewExecutionError::temporary(format!("the model gateway could not be reached: {error}"), None))?;
        let status = response.status();
        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(error) if status.is_server_error() || status.as_u16() == 408 || status.as_u16() == 429 => {
                return Err(AiReviewExecutionError::temporary(format!("the model gateway returned {status} with an unreadable body: {error}"), None));
            }
            Err(error) => return Err(AiReviewExecutionError::permanent(format!("the model gateway answer is not JSON: {error}"))),
        };
        if !status.is_success() {
            let detail = format!("the model gateway answered {status}: {}", body.get("error").cloned().unwrap_or(Value::Null));
            if status.is_server_error() || status.as_u16() == 408 || status.as_u16() == 429 {
                let retry_at = body.get("retry_at").and_then(Value::as_str).and_then(|value| DateTime::parse_from_rfc3339(value).ok()).map(|value| value.with_timezone(&Utc));
                return Err(AiReviewExecutionError::temporary(detail, retry_at));
            }
            return Err(AiReviewExecutionError::permanent(detail));
        }
        body.get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| AiReviewExecutionError::permanent("the model gateway answer has no message content"))
        }.await;
        if let Err(error) = self.runs.release_deployment_slot(slot_id).await {
            tracing::warn!(%error, %deployment_id, %run_id, "failed to release AI review deployment slot; it will expire");
        }
        result
    }
}

pub(crate) struct AiReviewWorkerDeps<'a> {
    /// `None` drains every repository (production); a test names its own repository so parallel
    /// tests never steal each other's runs from the one shared database.
    pub repo: Option<RepoId>,
    pub runs: &'a dyn AiReviewRuleRepository,
    pub merge_requests: &'a dyn MergeRequestRepository,
    pub git_backend: &'a dyn GitBackend,
    pub comments: &'a dyn CommitCommentRepository,
    pub summaries: &'a dyn AiReviewSummaryRepository,
    pub check_runs: &'a dyn CheckRunRepository,
    pub branch_protection: &'a dyn BranchProtectionRepository,
    pub agent_tasks: &'a dyn AgentTaskRepository,
    pub process_tasks: &'a dyn AiReviewProcessTaskRepository,
    pub pool: &'a PgPool,
    pub follow_ups: &'a dyn AiReviewFollowUpRepository,
    pub executor: &'a dyn AiReviewExecutor,
    /// The separate permission D4 requires for follow-up tasks (the admin gate of the rule's own
    /// settings is that permission, so the drain passes `true`).
    pub follow_up_allowed: bool,
}

#[derive(Debug)]
pub(crate) enum AiReviewDrainOutcome {
    Nothing,
    Published {
        run_id: uuid::Uuid,
        comment_id: uuid::Uuid,
    },
    DryRunCompleted {
        run_id: uuid::Uuid,
    },
    Refused {
        run_id: uuid::Uuid,
        reason: String,
    },
    Failed {
        run_id: uuid::Uuid,
        reason: String,
    },
}

/// One pass over the queue: claims at most one run and takes it to a terminal state.
pub(crate) async fn drain_one(
    deps: &AiReviewWorkerDeps<'_>,
) -> Result<AiReviewDrainOutcome, Error> {
    let settings = queue_settings(deps.pool).await;
    let Some(mut run) = deps
        .runs
        .claim_run(deps.repo, i64::from(settings.stale_run_seconds))
        .await?
    else {
        return Ok(AiReviewDrainOutcome::Nothing);
    };
    let dry_run_tag: Option<String> = sqlx::query_scalar(
        "SELECT selected_tag FROM ai_review_dry_run d JOIN ai_review_run r ON r.id = d.run_id WHERE r.id = $1",
    )
    .bind(run.id)
    .fetch_optional(deps.pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read AI review dry-run: {error}")))?;
    let is_dry_run = dry_run_tag.is_some();
    if let Some(tag) = dry_run_tag {
        run.selected_tag = tag;
        sqlx::query("UPDATE ai_review_dry_run SET status = 'running' WHERE run_id = $1 AND status IN ('queued', 'running')")
            .bind(run.id)
            .execute(deps.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to mark AI review dry-run running: {error}")))?;
    }
    let Some(rule) = deps.runs.get_rule(run.repo_id).await? else {
        return cancel(deps, &run, "the repository has no AI review rule").await;
    };
    if !rule.enabled {
        return cancel(deps, &run, "the AI review rule is disabled").await;
    }
    let models = rule
        .reviewers
        .iter()
        .map(|reviewer| reviewer.model.as_str())
        .chain(rule.synthesizer_model.iter().map(String::as_str));
    for model in models {
        if let Err(reason) = deps.executor.authorize(run.repo_id, model).await {
            return cancel(
                deps,
                &run,
                &format!("the run is not admitted by the current provider policy: {reason}"),
            )
            .await;
        }
    }
    let mr = deps.merge_requests.get(run.mr_id).await?;
    if mr.target_repo_id != run.repo_id || mr.source_repo_id != run.repo_id {
        return cancel(
            deps,
            &run,
            "the run's merge request belongs to another repository",
        )
        .await;
    }
    if is_dry_run {
        if rule.trigger_mode != AiReviewTriggerMode::Tags {
            return cancel(deps, &run, "managed dry-run requires tag-based review").await;
        }
        let base = match common::Oid::new(run.base_sha.clone()) {
            Ok(oid) => oid,
            Err(error) => return fail(deps, &run, &format!("the saved base SHA is invalid: {error}")).await,
        };
        let head = match common::Oid::new(run.head_sha.clone()) {
            Ok(oid) => oid,
            Err(error) => return fail(deps, &run, &format!("the saved head SHA is invalid: {error}")).await,
        };
        let diff = match deps.git_backend.diff_tree(mr.target_repo_id, base, head, git::DiffBudget::default()).await {
            Ok(diff) => diff,
            Err(error) => return fail(deps, &run, &format!("the saved diff cannot be read: {error}")).await,
        };
        return drain_managed_process(deps, &run, &mr, &diff, settings).await;
    }
    if mr.status != MergeRequestStatus::Open {
        return cancel(deps, &run, "the merge request is not open").await;
    }
    match rule.trigger_mode {
        AiReviewTriggerMode::Title if !title_carries_marker(&mr.title) => {
            return cancel(
                deps,
                &run,
                "the merge request title no longer carries the AI Review marker",
            )
            .await;
        }
        AiReviewTriggerMode::Tags if !mr.tags.iter().any(|tag| tag == &run.selected_tag) => {
            return cancel(
                deps,
                &run,
                "the selected AI review tag is no longer present",
            )
            .await;
        }
        _ => {}
    }
    let source =
        match resolve_branch_tip(deps.git_backend, mr.source_repo_id, &mr.source_branch).await {
            Ok(oid) => oid,
            Err(error) => {
                return fail(
                    deps,
                    &run,
                    &format!("the source branch cannot be resolved: {error}"),
                )
                .await;
            }
        };
    if source.as_str() != run.head_sha {
        // A newer head has its own run queued (the trigger enqueues it); this one reviews a state
        // that is not the merge request any more.
        return cancel(
            deps,
            &run,
            "the merge request head moved since this run was queued",
        )
        .await;
    }
    let target =
        match resolve_branch_tip(deps.git_backend, mr.target_repo_id, &mr.target_branch).await {
            Ok(oid) => oid,
            Err(error) => {
                return fail(
                    deps,
                    &run,
                    &format!("the target branch cannot be resolved: {error}"),
                )
                .await;
            }
        };
    let base = match deps
        .git_backend
        .merge_base(mr.target_repo_id, target, source.clone(), None)
        .await
    {
        Ok(oid) => oid,
        Err(error) => {
            return fail(
                deps,
                &run,
                &format!("the merge base cannot be resolved: {error}"),
            )
            .await;
        }
    };
    if base.as_str() != run.base_sha {
        return cancel(
            deps,
            &run,
            "the merge request merge base moved since this run was queued",
        )
        .await;
    }
    let diff = match deps
        .git_backend
        .diff_tree(mr.target_repo_id, base, source, git::DiffBudget::default())
        .await
    {
        Ok(diff) => diff,
        Err(error) => return fail(deps, &run, &format!("the diff cannot be read: {error}")).await,
    };
    if rule.trigger_mode == AiReviewTriggerMode::Tags {
        return drain_managed_process(deps, &run, &mr, &diff, settings).await;
    }
    let rendered = render_diff(&diff);
    let subject = AiReviewSubject {
        title: &mr.title,
        description: &mr.description,
        diff: &rendered,
    };
    let outcome = match run_review(
        &rule,
        run.id,
        run.repo_id,
        deps.executor,
        &subject,
        AiReviewLimits::production(Duration::from_secs(
            u64::try_from(settings.max_run_duration_seconds).unwrap_or_default(),
        )),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(failure) => return fail(deps, &run, &failure.to_string()).await,
    };
    let failure_reason = outcome.failure.as_ref().map(ToString::to_string);
    if let Some(AiReviewFailure::ModelFailed {
        retryable: true,
        consume_retry,
        retry_at,
        ..
    }) = outcome.failure.as_ref()
    {
        let retry_count = deps.runs.retry_count(run.id).await?;
        if !*consume_retry || retry_count < settings.retry_limit {
            let retry_at = retry_at
                .to_owned()
                .unwrap_or_else(|| retry_time(retry_count, settings));
            let retry_limit = (*consume_retry).then_some(settings.retry_limit);
            if deps
                .runs
                .reschedule_run(run.id, retry_at, retry_limit)
                .await?
            {
                return Ok(AiReviewDrainOutcome::Nothing);
            }
        }
    }
    let reviewers: Vec<(i16, &str)> = outcome
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.position, reviewer.text.as_str()))
        .collect();
    let (findings, _rejected) = validate_and_reject(&reviewers, &diff);
    let review_outcome = match outcome.failure.as_ref() {
        Some(_) if outcome.reviewers.is_empty() => "unavailable",
        Some(_) => "incomplete",
        None if findings.is_empty() => "passed",
        None => "findings",
    };
    let publish_deps = AiReviewPublishDeps {
        runs: deps.runs,
        merge_requests: deps.merge_requests,
        git_backend: deps.git_backend,
        comments: deps.comments,
        summaries: deps.summaries,
        agent_tasks: deps.agent_tasks,
        follow_ups: deps.follow_ups,
    };
    match publish_review(
        &publish_deps,
        run.id,
        &mr.author_subject,
        &findings,
        deps.follow_up_allowed,
        Some((review_outcome, failure_reason.as_deref())),
    )
    .await?
    {
        AiReviewPublishOutcome::Published(summary) => {
            let rules = deps
                .branch_protection
                .list_effective_rules(run.repo_id)
                .await?;
            ai_review_check::complete(
                deps.check_runs,
                Identity::from(&run),
                &mr,
                rule.trigger_mode,
                ai_review_check::Completion {
                    required: ai_review_check::is_required(&mr.target_branch, &rules),
                    findings: &findings,
                    outcome: review_outcome,
                    reason: failure_reason.as_deref(),
                },
            )
            .await?;
            deps.runs
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Running),
                    AiReviewRunState::Published,
                )
                .await?;
            Ok(AiReviewDrainOutcome::Published {
                run_id: run.id,
                comment_id: summary.comment_id,
            })
        }
        AiReviewPublishOutcome::Refused { reason } => Ok(AiReviewDrainOutcome::Refused {
            run_id: run.id,
            reason,
        }),
    }
}

async fn drain_managed_process(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    mr: &metadata::MergeRequest,
    diff: &TreeDiff,
    settings: AiReviewQueueSettings,
) -> Result<AiReviewDrainOutcome, Error> {
    let blocker: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(r.context_blocker, (
             SELECT ar.summary FROM ai_review_process_task pt
             JOIN agent_run ar ON ar.agent_task_id = pt.agent_task_id
             WHERE pt.review_run_id = r.id AND pt.stage = r.current_stage
               AND ar.status = 'failed' AND ar.outcome = 'review_context_blocked'
             ORDER BY ar.created_at DESC, ar.id DESC LIMIT 1
         )) FROM ai_review_run r WHERE r.id = $1",
    )
    .bind(run.id)
    .fetch_one(deps.pool)
    .await
    .map_err(|error| {
        Error::Other(format!(
            "failed to read the AI review context blocker: {error}"
        ))
    })?;
    if let Some(reason) = blocker {
        return fail(deps, run, &reason).await;
    }
    let (Some(process_id), Some(process_version)) = (run.process_id, run.process_version) else {
        return fail(deps, run, "tag-triggered run has no pinned process version").await;
    };
    let Some(process) = deps
        .runs
        .get_process_version(process_id, process_version)
        .await?
    else {
        return fail(
            deps,
            run,
            "the pinned AI review process version is unavailable",
        )
        .await;
    };
    let stage_index = usize::try_from(run.current_stage)
        .map_err(|_| Error::Other("AI review stage index is negative".to_owned()))?;
    let Some(stage) = process.stages.get(stage_index) else {
        return fail(
            deps,
            run,
            "the pinned AI review process has no current stage",
        )
        .await;
    };

    let mut reviewer_results = Vec::with_capacity(stage.profiles.len());
    let mut reviewers_pending = false;
    for (position, profile_id) in stage.profiles.iter().enumerate() {
        let position = i16::try_from(position).map_err(|_| {
            Error::Other("AI review stage has too many reviewer profiles".to_owned())
        })?;
        let (binding, task) = ensure_process_task(
            deps,
            ProcessTaskContext {
                run,
                mr,
                process: &process,
                stage: run.current_stage,
                kind: AiReviewProcessTaskKind::Reviewer,
                position,
                profile_id: *profile_id,
                reviewer_summary: "",
            },
        )
        .await?;
        if task.status != AgentTaskStatus::Done {
            reviewers_pending = true;
            if stage.mode == AiReviewSequenceMode::Sequential {
                break;
            }
            continue;
        }
        let Some(result) = binding.result_body else {
            reviewers_pending = true;
            if stage.mode == AiReviewSequenceMode::Sequential {
                break;
            }
            continue;
        };
        reviewer_results.push((position, result));
    }
    if reviewers_pending || reviewer_results.len() != stage.profiles.len() {
        return defer_run(deps, run, settings).await;
    }

    let reviewer_summary = reviewer_results
        .iter()
        .map(|(position, result)| format!("Reviewer {position}:\n{result}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (supervisor, supervisor_task) = ensure_process_task(
        deps,
        ProcessTaskContext {
            run,
            mr,
            process: &process,
            stage: run.current_stage,
            kind: AiReviewProcessTaskKind::Supervisor,
            position: 0,
            profile_id: process.supervisor_profile_id,
            reviewer_summary: &reviewer_summary,
        },
    )
    .await?;
    if supervisor_task.status != AgentTaskStatus::Done {
        return defer_run(deps, run, settings).await;
    }
    let Some(supervisor_result) = supervisor.result_body else {
        return defer_run(deps, run, settings).await;
    };

    if stage_index + 1 < process.stages.len() {
        if !deps
            .process_tasks
            .advance_stage(run.id, run.current_stage)
            .await?
        {
            return Ok(AiReviewDrainOutcome::Nothing);
        }
        let retry_at =
            Utc::now() + ChronoDuration::seconds(i64::from(settings.poll_interval_seconds));
        deps.runs.reschedule_run(run.id, retry_at, None).await?;
        return Ok(AiReviewDrainOutcome::Nothing);
    }
    let reviewer_output = [(0_i16, supervisor_result.as_str())];
    let (findings, _rejected) = validate_and_reject(&reviewer_output, diff);
    let is_dry_run: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM ai_review_dry_run WHERE run_id = $1)")
        .bind(run.id)
        .fetch_one(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to inspect AI review dry-run state: {error}")))?;
    if is_dry_run {
        let findings = serde_json::to_value(&findings)
            .map_err(|error| Error::Other(format!("failed to serialize AI review dry-run findings: {error}")))?;
        let updated = sqlx::query(
            "UPDATE ai_review_dry_run SET status = 'completed', findings = $2, error = NULL, finished_at = now() WHERE run_id = $1 AND status = 'running'",
        )
        .bind(run.id)
        .bind(findings)
        .execute(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to save AI review dry-run findings: {error}")))?;
        if updated.rows_affected() != 1 {
            return Err(Error::Conflict("AI review dry-run is no longer running".to_owned()));
        }
        deps.runs.set_run_state(run.id, Some(AiReviewRunState::Running), AiReviewRunState::DryRunCompleted).await?;
        return Ok(AiReviewDrainOutcome::DryRunCompleted { run_id: run.id });
    }
    let publish_deps = AiReviewPublishDeps {
        runs: deps.runs,
        merge_requests: deps.merge_requests,
        git_backend: deps.git_backend,
        comments: deps.comments,
        summaries: deps.summaries,
        agent_tasks: deps.agent_tasks,
        follow_ups: deps.follow_ups,
    };
    match publish_review(
        &publish_deps,
        run.id,
        &mr.author_subject,
        &findings,
        deps.follow_up_allowed,
        Some((
            if findings.is_empty() {
                "passed"
            } else {
                "findings"
            },
            None,
        )),
    )
    .await?
    {
        AiReviewPublishOutcome::Published(summary) => {
            let rules = deps
                .branch_protection
                .list_effective_rules(run.repo_id)
                .await?;
            ai_review_check::complete(
                deps.check_runs,
                Identity::from(run),
                mr,
                AiReviewTriggerMode::Tags,
                ai_review_check::Completion {
                    required: ai_review_check::is_required(&mr.target_branch, &rules),
                    findings: &findings,
                    outcome: if findings.is_empty() {
                        "passed"
                    } else {
                        "findings"
                    },
                    reason: None,
                },
            )
            .await?;
            deps.runs
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Running),
                    AiReviewRunState::Published,
                )
                .await?;
            Ok(AiReviewDrainOutcome::Published {
                run_id: run.id,
                comment_id: summary.comment_id,
            })
        }
        AiReviewPublishOutcome::Refused { reason } => Ok(AiReviewDrainOutcome::Refused {
            run_id: run.id,
            reason,
        }),
    }
}

struct ProcessTaskContext<'a> {
    run: &'a AiReviewRun,
    mr: &'a metadata::MergeRequest,
    process: &'a AiReviewProcess,
    stage: i16,
    kind: AiReviewProcessTaskKind,
    position: i16,
    profile_id: uuid::Uuid,
    reviewer_summary: &'a str,
}

async fn ensure_process_task(
    deps: &AiReviewWorkerDeps<'_>,
    context: ProcessTaskContext<'_>,
) -> Result<(AiReviewProcessTask, metadata::AgentTask), Error> {
    let ProcessTaskContext {
        run,
        mr,
        process,
        stage,
        kind,
        position,
        profile_id,
        reviewer_summary,
    } = context;
    let existing = deps
        .process_tasks
        .list_stage(run.id, stage)
        .await?
        .into_iter()
        .find(|task| task.kind == kind && task.position == position);
    let task_id = existing.as_ref().map_or_else(
        || metadata::deterministic_process_task_id(run.id, stage, kind, position),
        |task| task.agent_task_id,
    );
    let task = match deps.agent_tasks.get(task_id).await {
        Ok(task) => task,
        Err(Error::NotFound(_)) => {
            let profile_version: Option<i32> = sqlx::query_scalar(
                "SELECT current_version FROM catalog_entity WHERE id = $1 AND kind = 'profile'",
            )
            .bind(profile_id)
            .fetch_optional(deps.pool)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to resolve AI review profile version: {error}"
                ))
            })?;
            let profile_version = profile_version.ok_or_else(|| {
                Error::NotFound(format!("AI review profile {profile_id} is unavailable"))
            })?;
            let role = match kind {
                AiReviewProcessTaskKind::Reviewer => "reviewer",
                AiReviewProcessTaskKind::Supervisor => "supervisor",
            };
            let tags = vec![
                role.to_owned(),
                format!("product-process-profile:{profile_id}@{profile_version}"),
            ];
            let task_title = format!("AI review {} for MR {}", kind.as_str(), mr.id);
            let description = format!(
                "Review merge request {} using the attached Context Pack.\nTag: {}.\nProcess {} version {}, stage {}.\nRole: {}.\n\nReviewer results:\n{}",
                mr.id, run.selected_tag, process.id, process.version, stage, role, reviewer_summary,
            );
            let trace = spec::SpecStore::new(deps.pool.clone())
                .ensure_operations_change(run.repo_id)
                .await?;
            deps.agent_tasks
                .create(
                    task_id,
                    run.repo_id,
                    &task_title,
                    &description,
                    AgentTaskPriority::Normal,
                    "ai-review",
                    Some(mr.id),
                    Some(trace.id),
                    &tags,
                )
                .await?
        }
        Err(error) => return Err(error),
    };
    let binding = match existing {
        Some(binding) => binding,
        None => {
            deps.process_tasks
                .bind_task(&AiReviewProcessTask {
                    review_run_id: run.id,
                    stage,
                    kind,
                    position,
                    profile_id,
                    agent_task_id: task_id,
                    result_body: None,
                })
                .await?
        }
    };
    Ok((binding, task))
}

async fn defer_run(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    settings: AiReviewQueueSettings,
) -> Result<AiReviewDrainOutcome, Error> {
    let retry_at = Utc::now() + ChronoDuration::seconds(i64::from(settings.poll_interval_seconds));
    deps.runs.reschedule_run(run.id, retry_at, None).await?;
    Ok(AiReviewDrainOutcome::Nothing)
}

fn retry_time(retry_count: i32, settings: AiReviewQueueSettings) -> DateTime<Utc> {
    Utc::now() + ChronoDuration::seconds(retry_delay_seconds(retry_count, settings))
}

fn retry_delay_seconds(retry_count: i32, settings: AiReviewQueueSettings) -> i64 {
    let exponent = u32::try_from(retry_count).unwrap_or_default().min(31);
    let multiplier = 1_i64.checked_shl(exponent).unwrap_or(i64::MAX);
    i64::from(settings.retry_base_seconds)
        .saturating_mul(multiplier)
        .min(i64::from(settings.retry_max_seconds))
}

#[cfg(test)]
mod tests {
    use super::{AiReviewQueueSettings, retry_delay_seconds};

    #[test]
    fn retry_backoff_uses_dynamic_bounds_and_caps_large_attempts() {
        let settings = AiReviewQueueSettings {
            poll_interval_seconds: 1,
            stale_run_seconds: 60,
            retry_limit: 5,
            retry_base_seconds: 10,
            retry_max_seconds: 45,
            slot_lease_seconds: 60,
            max_run_duration_seconds: 60,
        };
        assert_eq!(retry_delay_seconds(0, settings), 10);
        assert_eq!(retry_delay_seconds(2, settings), 40);
        assert_eq!(retry_delay_seconds(i32::MAX, settings), 45);
    }
}

async fn cancel(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    reason: &str,
) -> Result<AiReviewDrainOutcome, Error> {
    sqlx::query(
        "UPDATE ai_review_dry_run SET status = 'cancelled', error = $2, finished_at = now() WHERE run_id = $1 AND status IN ('queued', 'running')",
    )
    .bind(run.id)
    .bind(reason)
    .execute(deps.pool)
    .await
    .map_err(|error| Error::Other(format!("failed to cancel AI review dry-run audit: {error}")))?;
    deps.runs
        .set_run_state(run.id, None, AiReviewRunState::Cancelled)
        .await?;
    Ok(AiReviewDrainOutcome::Refused {
        run_id: run.id,
        reason: reason.to_owned(),
    })
}

async fn fail(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    reason: &str,
) -> Result<AiReviewDrainOutcome, Error> {
    let is_dry_run: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM ai_review_dry_run WHERE run_id = $1)")
        .bind(run.id)
        .fetch_one(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to inspect AI review dry-run failure: {error}")))?;
    if is_dry_run {
        sqlx::query("UPDATE ai_review_dry_run SET status = 'failed', error = $2, finished_at = now() WHERE run_id = $1")
            .bind(run.id)
            .bind(reason)
            .execute(deps.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to save AI review dry-run failure: {error}")))?;
        deps.runs.set_run_state(run.id, None, AiReviewRunState::Failed).await?;
        return Ok(AiReviewDrainOutcome::Failed { run_id: run.id, reason: reason.to_owned() });
    }
    match deps.merge_requests.get(run.mr_id).await {
        Ok(mr) => {
            if let Some(rule) = deps.runs.get_rule(run.repo_id).await? {
                let rules = deps
                    .branch_protection
                    .list_effective_rules(run.repo_id)
                    .await?;
                ai_review_check::complete(
                    deps.check_runs,
                    Identity::from(run),
                    &mr,
                    rule.trigger_mode,
                    ai_review_check::Completion {
                        required: ai_review_check::is_required(&mr.target_branch, &rules),
                        findings: &[],
                        outcome: "unavailable",
                        reason: Some(reason),
                    },
                )
                .await?;
            }
        }
        Err(Error::NotFound(_)) => {}
        Err(error) => return Err(error),
    }
    deps.runs
        .set_run_state(run.id, None, AiReviewRunState::Failed)
        .await?;
    Ok(AiReviewDrainOutcome::Failed {
        run_id: run.id,
        reason: reason.to_owned(),
    })
}

/// The diff as the reviewers read it: every new-side line carries its number, so an anchor the
/// model writes can be checked against the same numbers the platform uses.
pub(crate) fn render_diff(diff: &TreeDiff) -> String {
    let mut out = String::new();
    for file in &diff.files {
        out.push_str(&format!("--- a/{}\n+++ b/{}\n", file.path, file.path));
        for hunk in &file.hunks {
            out.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
            ));
            let mut new_line = hunk.new_start;
            for line in &hunk.lines {
                let prefix = match line.kind {
                    DiffLineKind::Added => '+',
                    DiffLineKind::Removed => '-',
                    DiffLineKind::Context => ' ',
                };
                if line.kind == DiffLineKind::Removed {
                    out.push_str(&format!("      {prefix}{}\n", line.content));
                } else {
                    out.push_str(&format!("{new_line:>5} {prefix}{}\n", line.content));
                    new_line += 1;
                }
                if out.len() > DIFF_MAX_CHARS {
                    out.push_str("... diff truncated by the platform ...\n");
                    return out;
                }
            }
        }
    }
    out
}

/// The production drain: one pass every idle interval, using the configured model gateway. Without
/// a gateway no reviewer can run, so the task is not started at all (the runs wait in the queue).
pub(crate) fn spawn(state: crate::AppState) {
    let Some(gateway) = state.model_gateway.clone() else {
        return;
    };
    let executor = GatewayAiReviewExecutor::new(
        gateway.base_url,
        gateway.service_token,
        state.db_pool.clone(),
    );
    tokio::spawn(async move {
        loop {
            let runs = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
            let summaries = PostgresAiReviewSummaryRepository::new(state.db_pool.clone());
            let process_tasks = PostgresAiReviewProcessTaskRepository::new(state.db_pool.clone());
            let follow_ups = PostgresAiReviewFollowUpRepository::new(state.db_pool.clone());
            let deps = AiReviewWorkerDeps {
                repo: None,
                runs: &runs,
                merge_requests: state.merge_requests.as_ref(),
                git_backend: state.git_backend.as_ref(),
                comments: state.commit_comments.as_ref(),
                summaries: &summaries,
                check_runs: state.check_runs.as_ref(),
                branch_protection: state.branch_protection.as_ref(),
                agent_tasks: state.agent_tasks.as_ref(),
                process_tasks: &process_tasks,
                pool: &state.db_pool,
                follow_ups: &follow_ups,
                executor: &executor,
                follow_up_allowed: true,
            };
            match drain_one(&deps).await {
                Ok(AiReviewDrainOutcome::Nothing) => {
                    let settings = queue_settings(&state.db_pool).await;
                    tokio::time::sleep(Duration::from_secs(
                        u64::try_from(settings.poll_interval_seconds).unwrap_or_default(),
                    ))
                    .await;
                }
                Ok(AiReviewDrainOutcome::Published { run_id, comment_id }) => {
                    tracing::info!(%run_id, %comment_id, "AI review run published")
                }
                Ok(AiReviewDrainOutcome::DryRunCompleted { run_id }) => {
                    tracing::info!(%run_id, "AI review dry-run completed without publication")
                }
                Ok(AiReviewDrainOutcome::Refused { run_id, reason }) => {
                    tracing::info!(%run_id, %reason, "AI review run refused")
                }
                Ok(AiReviewDrainOutcome::Failed { run_id, reason }) => {
                    tracing::warn!(%run_id, %reason, "AI review run failed")
                }
                Err(error) => {
                    tracing::warn!(error = %error, "AI review drain failed; retrying after the idle interval");
                    let settings = queue_settings(&state.db_pool).await;
                    tokio::time::sleep(Duration::from_secs(
                        u64::try_from(settings.poll_interval_seconds).unwrap_or_default(),
                    ))
                    .await;
                }
            }
        }
    });
}
