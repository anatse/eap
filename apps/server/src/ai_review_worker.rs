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

use crate::ai_review_check::{Completion, Identity, complete as complete_check};
use crate::ai_review_findings::validate_and_reject;
use crate::ai_review_pipeline::{AiReviewExecutionError, AiReviewExecutor, AiReviewLimits, AiReviewSubject, run_review};
use crate::ai_review_publish::{AiReviewPublishDeps, AiReviewPublishOutcome, publish_review};
use crate::ai_review_trigger::title_carries_marker;
use crate::merge_requests::resolve_branch_tip;
use async_trait::async_trait;
use common::{Error, RepoId};
use git::{DiffLineKind, GitBackend, TreeDiff};
use metadata::{
    AgentTaskPriority, AgentTaskRepository, AgentTaskStatus, AiReviewFollowUpRepository,
    AiReviewProcess, AiReviewProcessTask, AiReviewProcessTaskKind, AiReviewProcessTaskRepository,
    AiReviewRuleRepository, AiReviewRun, AiReviewRunState, AiReviewSequenceMode,
    AiReviewSummaryRepository, AiReviewTriggerMode, CommitCommentRepository,
    MergeRequestRepository, MergeRequestStatus, PostgresAiReviewFollowUpRepository,
    PostgresAiReviewProcessTaskRepository, PostgresAiReviewRuleRepository,
    PostgresAiReviewSummaryRepository,
};
use serde_json::Value;
use sqlx::PgPool;
use std::time::Duration;

/// A run left `running` longer than this is treated as a crashed attempt and claimed again.
const CLAIM_STALE_AFTER_SECONDS: i64 = 600;
/// How long the idle drain waits between empty passes.
const DRAIN_IDLE: Duration = Duration::from_secs(10);
/// The rendered diff handed to the reviewers; the token budget refuses an oversized one before any
/// call, this only keeps the render itself bounded.
const DIFF_MAX_CHARS: usize = 200_000;

/// The model gateway as an [`AiReviewExecutor`]: one non-streaming OpenAI-compatible request, the
/// service token, and the gateway's own admission/accounting in front of the provider.
pub(crate) struct GatewayAiReviewExecutor {
    client: reqwest::Client,
    base_url: String,
    service_token: String,
    pool: PgPool,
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
            pool,
        }
    }
}

/// Resolves the deployment within the MR repository's organization and fails closed unless its
/// provider and declared data region are allowed by that organization's current policy.
pub(crate) async fn resolve_deployment(
    pool: &PgPool,
    repo_id: RepoId,
    model: &str,
) -> Result<(uuid::Uuid, uuid::Uuid, String), String> {
    let org_id: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(pool)
            .await
            .map_err(|error| format!("the review organization could not be read: {error}"))?
            .flatten();
    let org_id = org_id
        .ok_or_else(|| "managed review requires an organization-owned repository".to_owned())?;
    let deployment_id = uuid::Uuid::parse_str(model.trim()).ok();
    let deployment: Option<(uuid::Uuid, serde_json::Value)> =
        if let Some(deployment_id) = deployment_id {
            sqlx::query_as(
                "SELECT e.id, v.body FROM catalog_entity e \
             JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version \
             WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.id = $2",
            )
            .bind(org_id)
            .bind(deployment_id)
            .fetch_optional(pool)
            .await
        } else {
            sqlx::query_as(
                "SELECT e.id, v.body FROM catalog_entity e \
             JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version \
             WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.slug = $2",
            )
            .bind(org_id)
            .bind(model.trim())
            .fetch_optional(pool)
            .await
        }
        .map_err(|error| format!("the organization model catalog could not be read: {error}"))?;
    let (deployment_id, deployment_body) = deployment.ok_or_else(|| {
        "the selected review deployment does not belong to the repository organization".to_owned()
    })?;
    if deployment_body
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("the selected review deployment is disabled".to_owned());
    }
    let provider_slug = deployment_body
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the review deployment has no provider".to_owned())?;
    let provider: Option<(uuid::Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT e.id, v.body FROM catalog_entity e \
         JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version \
         WHERE e.org_id = $1 AND e.kind = 'provider' AND e.slug = $2",
    )
    .bind(org_id)
    .bind(provider_slug)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("the organization provider catalog could not be read: {error}"))?;
    let (provider_id, provider_body) =
        provider.ok_or_else(|| "the review provider is missing".to_owned())?;
    if provider_body
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("the review provider is disabled".to_owned());
    }
    let region = provider_body
        .get("data_residency")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the review provider has no declared data residency".to_owned())?;
    let policy: Option<(Vec<String>,)> =
        sqlx::query_as("SELECT allowed_regions FROM ai_review_data_policy WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| {
                format!("the organization review policy could not be read: {error}")
            })?;
    let Some((allowed_regions,)) = policy else {
        return Err("the organization has no AI review data policy".to_owned());
    };
    if !allowed_regions.iter().any(|allowed| allowed == region) {
        return Err("the review provider data residency is not allowed".to_owned());
    }
    let provider_allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM ai_review_allowed_provider WHERE org_id = $1 AND provider_id = $2)",
    )
    .bind(org_id)
    .bind(provider_id)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("the organization review provider allowlist could not be read: {error}"))?;
    if !provider_allowed {
        return Err("the review provider is not allowed by the organization".to_owned());
    }
    Ok((deployment_id, provider_id, region.to_owned()))
}

#[async_trait]
impl AiReviewExecutor for GatewayAiReviewExecutor {
    async fn authorize(&self, repo_id: RepoId, model: &str) -> Result<(), String> {
        resolve_deployment(&self.pool, repo_id, model)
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
            resolve_deployment(&self.pool, repo_id, model).await.map_err(|error| AiReviewExecutionError::temporary(error, None))?;
        let audit_payload = serde_json::json!({
            "run_id": run_id,
            "repo_id": repo_id.as_uuid(),
            "deployment_id": deployment_id,
            "provider_id": provider_id,
            "data_residency": data_residency,
            "redacted_values": redacted_values,
        });
        sqlx::query("INSERT INTO audit_event (event_type, payload) VALUES ('managed-review-model-call', $1)")
            .bind(audit_payload)
            .execute(&self.pool)
            .await
            .map_err(|_| AiReviewExecutionError::permanent("the model-call audit could not be recorded; refusing the provider request"))?;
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
        let body: Value = response
            .json()
            .await
            .map_err(|error| AiReviewExecutionError::temporary(format!("the model gateway answer is not JSON: {error}"), None))?;
        if !status.is_success() {
            return Err(AiReviewExecutionError::permanent(format!(
                "the model gateway answered {status}: {}",
                body.get("error").cloned().unwrap_or(Value::Null)
            )));
        }
        body.get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| AiReviewExecutionError::permanent("the model gateway answer has no message content"))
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
    pub agent_tasks: &'a dyn AgentTaskRepository,
    pub process_tasks: &'a dyn AiReviewProcessTaskRepository,
    pub pool: &'a PgPool,
    pub follow_ups: &'a dyn AiReviewFollowUpRepository,
    pub check_runs: &'a dyn metadata::CheckRunRepository,
    pub branch_protection: &'a dyn metadata::BranchProtectionRepository,
    pub executor: &'a dyn AiReviewExecutor,
    pub validation: Option<&'a agentgw::AgentGateway>,
    /// The separate permission D4 requires for follow-up tasks (the admin gate of the rule's own
    /// settings is that permission, so the drain passes `true`).
    pub follow_up_allowed: bool,
}

#[derive(Debug)]
pub(crate) enum AiReviewDrainOutcome {
    Nothing,
    DryRunComplete {
        run_id: uuid::Uuid,
    },
    Published {
        run_id: uuid::Uuid,
        comment_id: uuid::Uuid,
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
    let Some(run) = deps
        .runs
        .claim_run(deps.repo, CLAIM_STALE_AFTER_SECONDS)
        .await?
    else {
        return Ok(AiReviewDrainOutcome::Nothing);
    };
    let dry_run: bool = sqlx::query_scalar("SELECT dry_run FROM ai_review_run WHERE id = $1")
        .bind(run.id)
        .fetch_one(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review run mode: {error}")))?;
    if dry_run {
        let mr = deps.merge_requests.get(run.mr_id).await?;
        if mr.target_repo_id != run.repo_id || mr.source_repo_id != run.repo_id {
            return cancel(deps, &run, "the dry-run's merge request belongs to another repository").await;
        }
        let base = common::Oid::new(run.base_sha.clone())?;
        let head = common::Oid::new(run.head_sha.clone())?;
        let diff = match deps.git_backend.diff_tree(run.repo_id, base, head, git::DiffBudget::default()).await {
            Ok(diff) => diff,
            Err(error) => return fail(deps, &run, "unavailable", &format!("the saved diff cannot be read: {error}")).await,
        };
        return drain_managed_process(deps, &run, &mr, &diff, &render_diff(&diff), true).await;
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
    if mr.target_repo_id != run.repo_id {
        return cancel(
            deps,
            &run,
            "the run's merge request belongs to another repository",
        )
        .await;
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
                    "unavailable",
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
                    "unavailable",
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
                "unavailable",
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
        Err(error) => return fail(deps, &run, "unavailable", &format!("the diff cannot be read: {error}")).await,
    };
    let rendered = render_diff(&diff);
    if rule.trigger_mode == AiReviewTriggerMode::Tags {
        return drain_managed_process(deps, &run, &mr, &diff, &rendered, false).await;
    }
    let snapshot = load_review_snapshot(deps.pool, run.id).await?;

    let subject = AiReviewSubject {
        title: &snapshot.title,
        description: &snapshot.description,
        diff: &rendered,
        language: snapshot.language,
    };
    let outcome = match run_review(
        &rule,
        run.id,
        run.repo_id,
        deps.executor,
        &subject,
        AiReviewLimits::production(Duration::from_secs(600)),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(failure) => return fail(deps, &run, "unavailable", &failure.to_string()).await,
    };
    let reviewers: Vec<(i16, &str)> = outcome
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.position, reviewer.text.as_str()))
        .collect();
    let (findings, _rejected) = validate_and_reject(&reviewers, &diff, snapshot.language);
    let publish_deps = AiReviewPublishDeps {
        pool: deps.pool,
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
        Some((if findings.is_empty() { "passed" } else { "findings" }, None)),
        snapshot.language,
    )
    .await?
    {
        AiReviewPublishOutcome::Published(summary) => {
            deps.runs
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Running),
                    AiReviewRunState::Published,
                )
                .await?;
            complete_review_check(deps, &run, &mr, &findings, if findings.is_empty() { "passed" } else { "findings" }, None).await?;
            Ok(AiReviewDrainOutcome::Published {
                run_id: run.id,
                comment_id: summary.comment_id,
            })
        },
        AiReviewPublishOutcome::Refused { reason } => Ok(AiReviewDrainOutcome::Refused {
            run_id: run.id,
            reason,
        }),
    }
}

// A queued execution is durable and deduplicated by review run, head and task.
async fn review_preflight(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    mr: &metadata::MergeRequest,
    process: &AiReviewProcess,
) -> Result<Option<Vec<Value>>, Error> {
    let Some(preflight) = &process.preflight else {
        return Ok(Some(Vec::new()));
    };
    let Some(gateway) = deps.validation else {
        return Ok(Some(vec![serde_json::json!({"status": "unavailable", "reason": "Validation executor is unavailable."})]));
    };
    let head = common::Oid::new(run.head_sha.clone())?;
    let executions = metadata::PostgresValidationExecutionRepository::new(deps.pool.clone());
    let mut results = Vec::with_capacity(preflight.tasks.len());
    let mut pending = false;
    for task in &preflight.tasks {
        let start = gateway.start_review_validation(
            run.repo_id, head.clone(), &preflight.image, &mr.author_subject, run.id, task,
        ).await;
        match start {
            Ok(start) => {
                let execution = executions.get(start.execution_id).await?;
                if execution.implementation_sha != run.head_sha {
                    return Err(Error::Other("validation execution head differs from the review head".into()));
                }
                pending |= matches!(execution.status.as_str(), "queued" | "preparing" | "running" | "cancelling");
                results.push(serde_json::json!({
                    "task_id": task, "status": execution.status, "execution_id": execution.id,
                }));
            }
            Err(error) if matches!(error.code.0, -32600 | -32602) => {
                results.push(serde_json::json!({
                    "task_id": task, "status": "unavailable", "reason": error.message,
                }));
            }
            Err(error) => return Err(Error::Other(format!("could not queue review preflight: {}", error.message))),
        }
    }
    Ok((!pending).then_some(results))
}

async fn drain_managed_process(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    mr: &metadata::MergeRequest,
    diff: &TreeDiff,
    rendered_diff: &str,
    dry_run: bool,
) -> Result<AiReviewDrainOutcome, Error> {
    let retry: Option<(Vec<i32>, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT block_path, requested_at FROM ai_review_stage_retry
         WHERE run_id = $1 ORDER BY requested_at DESC LIMIT 1",
    )
    .bind(run.id).fetch_optional(deps.pool).await
    .map_err(|error| Error::Other(format!("failed to read the review retry deadline: {error}")))?;
    let started_at = retry.as_ref().map_or(run.created_at, |(_, started)| *started);
    if chrono::Utc::now() - started_at >= chrono::Duration::minutes(10) {
        return fail(
            deps,
            run,
            "incomplete",
            "the managed review exceeded its ten-minute deadline",
        )
        .await;
    }
    let (Some(process_id), Some(process_version)) = (run.process_id, run.process_version) else {
        return fail(
            deps,
            run,
            "unavailable",
            "tag-triggered run has no pinned process version",
        )
        .await;
    };
    let Some(process) = deps
        .runs
        .get_process_version(process_id, process_version)
        .await?
    else {
        return fail(
            deps,
            run,
            "unavailable",
            "the pinned AI review process version is unavailable",
        )
        .await;
    };
    let snapshot = load_review_snapshot(deps.pool, run.id).await?;
    let preflight = if snapshot.coverage.is_some() {
        None
    } else {
        let Some(results) = review_preflight(deps, run, mr, &process).await? else {
            return defer_run(deps, run).await;
        };
        Some(results)
    };
    let mut block_states = std::collections::HashMap::new();
    let mut saved_branches = std::collections::HashMap::new();
    for path in process.tree.block_paths() {
        let (status, selected_case) = deps.process_tasks.ensure_block(run.id, &path).await?;
        if let Some(selected_case) = selected_case {
            saved_branches.insert(path.clone(), selected_case);
        }
        block_states.insert(path, status);
    }
    deps.process_tasks
        .set_block_status(run.id, &[], "running", None)
        .await?;
    let mut outcomes = std::collections::HashMap::new();
    let mut finding_counts = std::collections::HashMap::new();
    let supervisor_results: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT binding.stage_id, binding.result_body
         FROM ai_review_process_task binding
         JOIN agent_task task ON task.id = binding.agent_task_id
         WHERE binding.review_run_id = $1 AND binding.kind = 'supervisor'
           AND binding.stage_id IS NOT NULL AND binding.result_body IS NOT NULL
           AND task.status = 'done'",
    )
    .bind(run.id)
    .fetch_all(deps.pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read durable stage outcomes: {error}")))?;
    for (stage_id, result) in supervisor_results {
        let parsed: Value = serde_json::from_str(&result).unwrap_or_default();
        let outcome = parsed
            .get("outcome")
            .and_then(Value::as_str)
            .unwrap_or("completed")
            .to_owned();
        let count = parsed
            .get("findings")
            .or_else(|| parsed.is_array().then_some(&parsed))
            .and_then(Value::as_array)
            .map_or(0, |findings| findings.len() as u32);
        outcomes.insert(stage_id, outcome);
        finding_counts.insert(stage_id, count);
    }
    let changed_paths: Vec<_> = diff.files.iter().map(|file| file.path.as_str()).collect();
    let requirements = if let Some(saved) = snapshot.coverage.as_ref().and_then(|value| value.get("referenced_requirements")) {
        serde_json::from_value(saved.clone()).map_err(|error| {
            Error::Other(format!("invalid saved review requirements: {error}"))
        })?
    } else {
        let mut requirements = spec::requirement_ids_in(&snapshot.description);
        let task_spec: Option<String> = sqlx::query_scalar(
            "SELECT source.text FROM agent_provenance provenance
             JOIN agent_task task ON task.id = provenance.agent_task_id AND task.repo_id = $2
             JOIN spec_change_task source ON source.id = task.spec_change_task_id
             WHERE provenance.merge_request_id = $1 AND provenance.repo_id = $2
             ORDER BY provenance.created_at DESC, provenance.id DESC LIMIT 1",
        )
        .bind(run.mr_id)
        .bind(run.repo_id.as_uuid())
        .fetch_optional(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read linked review requirements: {error}")))?;
        if let Some(task_spec) = task_spec {
            requirements.extend(spec::requirement_ids_in(&task_spec));
        }
        for line in diff.files.iter()
            .flat_map(|file| &file.hunks)
            .flat_map(|hunk| &hunk.lines)
            .filter(|line| line.kind != DiffLineKind::Context)
        {
            requirements.extend(spec::requirement_ids_in(&line.content));
        }
        requirements
    };
    if let Some(preflight) = preflight {
        let traceability: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT status, conclusion FROM mr_status_check
             WHERE repo_id = $1 AND sha = $2 AND context = 'spec/traceability'",
        )
        .bind(run.repo_id.as_uuid())
        .bind(&run.head_sha)
        .fetch_optional(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read review traceability: {error}")))?;
        let traceability = traceability.map_or_else(
            || serde_json::json!({ "status": "unavailable" }),
            |(status, conclusion)| serde_json::json!({ "status": status, "conclusion": conclusion }),
        );
        sqlx::query("UPDATE ai_review_run
                     SET mr_snapshot = COALESCE(mr_snapshot, '{}'::jsonb) || $2
                     WHERE id = $1 AND (mr_snapshot->'coverage') IS NULL")
            .bind(run.id)
            .bind(serde_json::json!({
                "coverage": {
                    "head_sha": run.head_sha,
                    "changed_path_count": changed_paths.len(),
                    "referenced_requirements": requirements,
                    "preflight": preflight,
                    "traceability": traceability,
                }
            }))
            .execute(deps.pool).await
            .map_err(|error| Error::Other(format!("failed to persist review coverage: {error}")))?;
    }
    let context = metadata::AiReviewConditionContext {
        changed_paths: &changed_paths,
        requirements: &requirements,
        task_type: snapshot.task_type.as_deref(),
        tag: &run.selected_tag,
        tags: &snapshot.tags,
        saved_branches: &saved_branches,
        outcomes: &outcomes,
        finding_counts: &finding_counts,
    };
    let selection = process.tree.selected_stages(&context);
    let pending_branch = selection.pending_branch;
    let selected_stages = &selection.stages;
    for (path, selected_case) in &selection.branch_selections {
        if saved_branches.contains_key(path) {
            continue;
        }
        let stored_case = (*selected_case).or(Some(-1));
        deps.process_tasks
            .set_block_status(run.id, path, "running", stored_case)
            .await?;
    }
    for path in &selection.skipped_paths {
        deps.process_tasks
            .set_block_status(run.id, path, "skipped", None)
            .await?;
        block_states.insert(path.clone(), "skipped".to_owned());
    }
    let mut frontier = process.tree.execution_frontier(&selection, &block_states);
    if let Some((retry_path, _)) = &retry
        && block_states.get(retry_path).is_some_and(|status| status == "pending" || status == "running")
    {
        frontier.ready_paths.retain(|path| path == retry_path);
    }
    let all_stage_ids = process.tree.stage_ids();
    let mut batch_pending = false;
    let mut highest_stage = None;
    for path in &frontier.ready_paths {
        let Some((_, stage_id, stage, supervisor_profile_id)) =
            selected_stages.iter().find(|stage| &stage.0 == path)
        else {
            return fail(
                deps,
                run,
                "incomplete",
                "the selected review stage is missing from its process tree",
            )
            .await;
        };
        let stage_number = all_stage_ids
            .iter()
            .position(|id| id == stage_id)
            .and_then(|index| i16::try_from(index).ok())
            .ok_or_else(|| {
                Error::InvalidInput("the review process has too many stages".to_owned())
            })?;
        highest_stage =
            Some(highest_stage.map_or(stage_number, |highest: i16| highest.max(stage_number)));
        match run_managed_stage(
            deps,
            run,
            ManagedStageContext {
                process: &process,
                snapshot: &snapshot,
                stage_path: path,
                stage_id: *stage_id,
                stage,
                supervisor_profile_id: *supervisor_profile_id,
                stage_number,
                rendered_diff,
            },
        )
        .await?
        {
            ManagedStageProgress::Done => {
                block_states.insert(path.clone(), "done".to_owned());
            }
            ManagedStageProgress::Pending => batch_pending = true,
            ManagedStageProgress::Failed => {
                return fail(deps, run, "incomplete", "a managed review stage failed").await;
            }
        }
    }
    if batch_pending {
        return defer_run(deps, run).await;
    }
    if let Some(highest_stage) = highest_stage {
        let target_stage = highest_stage.checked_add(1).ok_or_else(|| {
            Error::InvalidInput("the review process has too many stages".to_owned())
        })?;
        for expected in run.current_stage..target_stage {
            if !deps.process_tasks.advance_stage(run.id, expected).await? {
                return Ok(AiReviewDrainOutcome::Nothing);
            }
        }
    }
    let after_batch = process.tree.execution_frontier(&selection, &block_states);
    if pending_branch || !after_batch.complete {
        if after_batch.ready_paths.is_empty()
            && block_states.values().any(|status| status == "failed")
        {
            return fail(deps, run, "incomplete", "the review still has a failed stage").await;
        }
        deps.runs
            .set_run_state(
                run.id,
                Some(AiReviewRunState::Running),
                AiReviewRunState::Queued,
            )
            .await?;
        return Ok(AiReviewDrainOutcome::Nothing);
    }
    let Some((_, terminal_stage_id, _, _)) = selected_stages.last() else {
        return fail(
            deps,
            run,
            "incomplete",
            "the pinned AI review process has no terminal stage",
        )
        .await;
    };
    let terminal_stage = all_stage_ids
        .iter()
        .position(|id| id == terminal_stage_id)
        .and_then(|index| i16::try_from(index).ok())
        .ok_or_else(|| Error::InvalidInput("the review process has too many stages".to_owned()))?;
    let supervisor_result = deps
        .process_tasks
        .list_stage(run.id, terminal_stage)
        .await?
        .into_iter()
        .find(|task| task.kind == AiReviewProcessTaskKind::Supervisor)
        .and_then(|task| task.result_body)
        .ok_or_else(|| {
            Error::Conflict("the terminal review stage has no durable supervisor result".to_owned())
        })?;
    let reviewer_output = [(0_i16, supervisor_result.as_str())];
    let (findings, _rejected) = validate_and_reject(&reviewer_output, diff, snapshot.language);
    if dry_run {
        for path in process.tree.block_paths() {
            if !selection.skipped_paths.contains(&path) {
                deps.process_tasks
                    .set_block_status(run.id, &path, "done", None)
                    .await?;
            }
        }
        deps.process_tasks
            .set_block_status(run.id, &[], "done", None)
            .await?;
        let result = serde_json::to_value(findings).map_err(|error| {
            Error::Other(format!("failed to serialize dry-run findings: {error}"))
        })?;
        let completed: Option<uuid::Uuid> = sqlx::query_scalar(
            "WITH completed AS (
                UPDATE ai_review_run SET dry_run_result = $2, state = 'dry_run_completed', updated_at = now()
                WHERE id = $1 AND state = 'running' AND dry_run RETURNING id
             ), audit AS (
                UPDATE ai_review_dry_run SET status = 'completed', findings = $2, finished_at = now()
                WHERE run_id IN (SELECT id FROM completed)
             )
             SELECT id FROM completed",
        )
        .bind(run.id)
        .bind(result)
        .fetch_optional(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to finish AI review dry-run: {error}")))?;
        if completed.is_none() {
            return Err(Error::Conflict(
                "AI review dry-run was no longer running".to_owned(),
            ));
        }
        return Ok(AiReviewDrainOutcome::DryRunComplete { run_id: run.id });
    }
    let publish_deps = AiReviewPublishDeps {
        pool: deps.pool,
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
        Some((if findings.is_empty() { "passed" } else { "findings" }, None)),
        snapshot.language,
    )
    .await?
    {
        AiReviewPublishOutcome::Published(summary) => {
            for path in process.tree.block_paths() {
                if !selection.skipped_paths.contains(&path) {
                    deps.process_tasks
                        .set_block_status(run.id, &path, "done", None)
                        .await?;
                }
            }
            deps.process_tasks
                .set_block_status(run.id, &[], "done", None)
                .await?;
            deps.runs
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Running),
                    AiReviewRunState::Published,
                )
                .await?;
            complete_review_check(deps, run, mr, &findings, if findings.is_empty() { "passed" } else { "findings" }, None).await?;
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

#[derive(serde::Deserialize)]
struct ReviewMrSnapshot {
    title: String,
    description: String,
    task_type: Option<String>,
    tags: Vec<String>,
    coverage: Option<Value>,
    #[serde(default)]
    language: metadata::AiReviewLanguage,
}

async fn load_review_snapshot(pool: &PgPool, run_id: uuid::Uuid) -> Result<ReviewMrSnapshot, Error> {
    let snapshot: sqlx::types::Json<ReviewMrSnapshot> = sqlx::query_scalar(
        "SELECT mr_snapshot FROM ai_review_run WHERE id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read the review snapshot: {error}")))?;
    Ok(snapshot.0)
}

struct ProcessTaskContext<'a> {
    run: &'a AiReviewRun,
    snapshot: &'a ReviewMrSnapshot,
    process: &'a AiReviewProcess,
    stage: i16,
    stage_id: uuid::Uuid,
    kind: AiReviewProcessTaskKind,
    position: i16,
    profile_id: uuid::Uuid,
    rendered_diff: &'a str,
    reviewer_summary: &'a str,
}

struct ManagedStageContext<'a> {
    process: &'a AiReviewProcess,
    snapshot: &'a ReviewMrSnapshot,
    stage_path: &'a [i32],
    stage_id: uuid::Uuid,
    stage: &'a metadata::AiReviewProcessStage,
    supervisor_profile_id: uuid::Uuid,
    stage_number: i16,
    rendered_diff: &'a str,
}

enum ManagedStageProgress {
    Pending,
    Done,
    Failed,
}

async fn run_managed_stage(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    context: ManagedStageContext<'_>,
) -> Result<ManagedStageProgress, Error> {
    let ManagedStageContext {
        process,
        snapshot,
        stage_path,
        stage_id,
        stage,
        supervisor_profile_id,
        stage_number,
        rendered_diff,
    } = context;
    deps.process_tasks
        .set_block_status(run.id, stage_path, "running", None)
        .await?;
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
                snapshot,
                process,
                stage: stage_number,
                stage_id,
                kind: AiReviewProcessTaskKind::Reviewer,
                position,
                profile_id: *profile_id,
                rendered_diff,
                reviewer_summary: "",
            },
        )
        .await?;
        if matches!(task.status, AgentTaskStatus::Cancelled | AgentTaskStatus::Blocked) {
            return Ok(ManagedStageProgress::Failed);
        }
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
        return Ok(ManagedStageProgress::Pending);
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
            snapshot,
            process,
            stage: stage_number,
            stage_id,
            kind: AiReviewProcessTaskKind::Supervisor,
            position: 0,
            profile_id: supervisor_profile_id,
            rendered_diff,
            reviewer_summary: &reviewer_summary,
        },
    )
    .await?;
    if matches!(supervisor_task.status, AgentTaskStatus::Cancelled | AgentTaskStatus::Blocked) {
        return Ok(ManagedStageProgress::Failed);
    }
    if supervisor_task.status != AgentTaskStatus::Done || supervisor.result_body.is_none() {
        return Ok(ManagedStageProgress::Pending);
    }
    deps.process_tasks
        .set_block_status(run.id, stage_path, "done", None)
        .await?;
    Ok(ManagedStageProgress::Done)
}

async fn ensure_process_task(
    deps: &AiReviewWorkerDeps<'_>,
    context: ProcessTaskContext<'_>,
) -> Result<(AiReviewProcessTask, metadata::AgentTask), Error> {
    let ProcessTaskContext {
        run,
        snapshot,
        process,
        stage,
        stage_id,
        kind,
        position,
        profile_id,
        rendered_diff,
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
            let profile: Option<(String, i32)> = sqlx::query_as(
                "SELECT slug, current_version FROM catalog_entity WHERE id = $1 AND kind = 'profile'",
            )
            .bind(profile_id)
            .fetch_optional(deps.pool)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to resolve AI review profile version: {error}"
                ))
            })?;
            let (profile_slug, profile_version) = profile.ok_or_else(|| {
                Error::NotFound(format!("AI review profile {profile_id} is unavailable"))
            })?;
            let role = match kind {
                AiReviewProcessTaskKind::Reviewer => "reviewer",
                AiReviewProcessTaskKind::Supervisor => "supervisor",
            };
            let tags = vec![
                role.to_owned(),
                format!("product-process-profile:{profile_slug}@{profile_version}"),
            ];
            let task_title = format!("AI review {} for MR {}", kind.as_str(), run.mr_id);
            let operations = spec::SpecStore::new(deps.pool.clone())
                .ensure_operations_change(run.repo_id)
                .await?;
            let description = format!(
                "Review merge request {} at head {} and base {}.\nTag: {}.\nProcess {} version {}, stage {}.\nRole: {}.\n\nTitle: {}\n\nDescription:\n{}\n\nDiff:\n{}\n\nReviewer results:\n{}",
                run.mr_id,
                run.head_sha,
                run.base_sha,
                run.selected_tag,
                process.id,
                process.version,
                stage,
                role,
                snapshot.title,
                snapshot.description,
                rendered_diff,
                reviewer_summary,
            );
            deps.agent_tasks
                .create(
                    task_id,
                    run.repo_id,
                    &task_title,
                    &description,
                    AgentTaskPriority::Normal,
                    "ai-review",
                    Some(run.mr_id),
                    Some(operations.id),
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
                    stage_id: Some(stage_id),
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
) -> Result<AiReviewDrainOutcome, Error> {
    deps.runs
        .set_run_state(
            run.id,
            Some(AiReviewRunState::Running),
            AiReviewRunState::Queued,
        )
        .await?;
    Ok(AiReviewDrainOutcome::Nothing)
}

async fn complete_review_check(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    mr: &metadata::MergeRequest,
    findings: &[crate::ai_review_findings::ValidatedFinding],
    outcome: &str,
    reason: Option<&str>,
) -> Result<(), Error> {
    let trigger_mode = deps
        .runs
        .get_rule(run.repo_id)
        .await?
        .map(|rule| rule.trigger_mode)
        .unwrap_or(AiReviewTriggerMode::Title);
    let rules = deps
        .branch_protection
        .list_effective_rules(run.repo_id)
        .await?;
    let required = crate::ai_review_check::is_required(&mr.target_branch, &rules);
    let scenario_failures = if required {
        crate::ai_review_check::scenario_failures(deps.pool, run.repo_id, &run.head_sha).await?
    } else {
        Vec::new()
    };
    complete_check(
        deps.check_runs,
        Identity::from(run),
        mr,
        trigger_mode,
        Completion {
            required,
            scenario_failures: &scenario_failures,
            findings,
            outcome,
            reason,
        },
    )
    .await
}

async fn cancel(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    reason: &str,
) -> Result<AiReviewDrainOutcome, Error> {
    deps.runs
        .set_run_state(run.id, Some(AiReviewRunState::Running), AiReviewRunState::Cancelled)
        .await?;
    Ok(AiReviewDrainOutcome::Refused {
        run_id: run.id,
        reason: reason.to_owned(),
    })
}

async fn fail(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    outcome: &str,
    reason: &str,
) -> Result<AiReviewDrainOutcome, Error> {
    let changed = deps.runs
        .set_run_state(run.id, Some(AiReviewRunState::Running), AiReviewRunState::Failed)
        .await?;
    let dry_run: bool = sqlx::query_scalar("SELECT dry_run FROM ai_review_run WHERE id = $1")
        .bind(run.id)
        .fetch_one(deps.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review run mode: {error}")))?;
    if changed && !dry_run {
        let mr = deps.merge_requests.get(run.mr_id).await?;
        complete_review_check(deps, run, &mr, &[], outcome, Some(reason)).await?;
        let publish_deps = AiReviewPublishDeps {
            pool: deps.pool,
            runs: deps.runs,
            merge_requests: deps.merge_requests,
            git_backend: deps.git_backend,
            comments: deps.comments,
            summaries: deps.summaries,
            agent_tasks: deps.agent_tasks,
            follow_ups: deps.follow_ups,
        };
        publish_review(
            &publish_deps,
            run.id,
            &mr.author_subject,
            &[],
            deps.follow_up_allowed,
            Some((outcome, Some(reason))),
            metadata::AiReviewLanguage::En,
        )
        .await?;
    }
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
pub(crate) fn spawn(state: crate::AppState, validation: agentgw::AgentGateway) {
    let fix_state = state.clone();
    tokio::spawn(async move {
        let mut cursor = None;
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(30));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            match crate::ai_review_fix::reconcile(&fix_state, cursor).await {
                Ok(next) => cursor = next,
                Err(error) => tracing::warn!(%error, "review fix reconciliation scan failed"),
            }
        }
    });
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
                agent_tasks: state.agent_tasks.as_ref(),
                process_tasks: &process_tasks,
                pool: &state.db_pool,
                follow_ups: &follow_ups,
                check_runs: state.check_runs.as_ref(),
                branch_protection: state.branch_protection.as_ref(),
                executor: &executor,
                validation: Some(&validation),
                follow_up_allowed: true,
            };
            match drain_one(&deps).await {
                Ok(AiReviewDrainOutcome::Nothing) => tokio::time::sleep(DRAIN_IDLE).await,
                Ok(AiReviewDrainOutcome::DryRunComplete { run_id }) => {
                    tracing::info!(%run_id, "AI review dry-run completed")
                }
                Ok(AiReviewDrainOutcome::Published { run_id, comment_id }) => {
                    if let Err(error) = crate::ai_review_fix::enqueue_published(&state, run_id).await {
                        tracing::warn!(%run_id, %error, "published AI review fixes could not be enqueued");
                    }
                    tracing::info!(%run_id, %comment_id, "AI review run published")
                }
                Ok(AiReviewDrainOutcome::Refused { run_id, reason }) => {
                    tracing::info!(%run_id, %reason, "AI review run refused")
                }
                Ok(AiReviewDrainOutcome::Failed { run_id, reason }) => {
                    tracing::warn!(%run_id, %reason, "AI review run failed")
                }
                Err(error) => {
                    tracing::warn!(error = %error, "AI review drain failed; retrying after the idle interval");
                    tokio::time::sleep(DRAIN_IDLE).await;
                }
            }
        }
    });
}
