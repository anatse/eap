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

use crate::ai_review_findings::validate_and_reject;
use crate::ai_review_pipeline::{AiReviewExecutor, AiReviewLimits, AiReviewSubject, run_review};
use crate::ai_review_publish::{AiReviewPublishDeps, AiReviewPublishOutcome, publish_review};
use crate::ai_review_trigger::title_carries_marker;
use crate::merge_requests::resolve_branch_tip;
use async_trait::async_trait;
use common::{Error, RepoId};
use git::{DiffLineKind, GitBackend, TreeDiff};
use metadata::{
    AgentTaskRepository, AiReviewFollowUpRepository, AiReviewRuleRepository, AiReviewRun,
    AiReviewRunState, AiReviewSummaryRepository, CommitCommentRepository, MergeRequestRepository,
    MergeRequestStatus, PostgresAiReviewFollowUpRepository, PostgresAiReviewRuleRepository,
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

/// The rule names a model, the gateway addresses a deployment. A UUID is taken as the deployment id
/// itself (tests and a caller that has one); anything else is a deployment slug in the catalog.
/// shortcut: the slug lookup is platform-wide, so two organizations with the same deployment slug
/// resolve to the newest one; resolve within the run's organization when that ambiguity is real.
async fn resolve_deployment(pool: &PgPool, model: &str) -> Result<uuid::Uuid, String> {
    if let Ok(id) = uuid::Uuid::parse_str(model.trim()) {
        return Ok(id);
    }
    let id: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM catalog_entity WHERE kind = 'deployment' AND slug = $1 ORDER BY current_version DESC LIMIT 1",
    )
    .bind(model.trim())
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("the model catalog could not be read: {error}"))?;
    id.ok_or_else(|| format!("no deployment {model:?} in the model catalog"))
}

#[async_trait]
impl AiReviewExecutor for GatewayAiReviewExecutor {
    async fn execute(&self, request: &Value) -> Result<String, String> {
        let model = request["model"].as_str().unwrap_or_default();
        let deployment_id = resolve_deployment(&self.pool, model).await?;
        let origin = "ai_review";
        let operation_id = uuid::Uuid::new_v4();
        let response = self
            .client
            .post(format!("{}/v1/deployments/{deployment_id}/diagnostics/{operation_id}/{origin}/chat/completions", self.base_url))
            .bearer_auth(&self.service_token)
            .json(request)
            .send()
            .await
            .map_err(|error| format!("the model gateway could not be reached: {error}"))?;
        let status = response.status();
        let body: Value = response
            .json()
            .await
            .map_err(|error| format!("the model gateway answer is not JSON: {error}"))?;
        if !status.is_success() {
            return Err(format!(
                "the model gateway answered {status}: {}",
                body.get("error").cloned().unwrap_or(Value::Null)
            ));
        }
        body.get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "the model gateway answer has no message content".to_owned())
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
    let Some(rule) = deps.runs.get_rule(run.repo_id).await? else {
        return cancel(deps, &run, "the repository has no AI review rule").await;
    };
    if !rule.enabled {
        return cancel(deps, &run, "the AI review rule is disabled").await;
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
    if !title_carries_marker(&mr.title) {
        return cancel(
            deps,
            &run,
            "the merge request title no longer carries the AI Review marker",
        )
        .await;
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
    let diff = match deps
        .git_backend
        .diff_tree(mr.target_repo_id, base, source, git::DiffBudget::default())
        .await
    {
        Ok(diff) => diff,
        Err(error) => return fail(deps, &run, &format!("the diff cannot be read: {error}")).await,
    };
    let rendered = render_diff(&diff);
    let subject = AiReviewSubject {
        title: &mr.title,
        description: &mr.description,
        diff: &rendered,
    };
    let outcome =
        match run_review(&rule, deps.executor, &subject, AiReviewLimits::production()).await {
            Ok(outcome) => outcome,
            Err(failure) => return fail(deps, &run, &failure.to_string()).await,
        };
    let reviewers: Vec<(i16, &str)> = outcome
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.position, reviewer.text.as_str()))
        .collect();
    let (findings, _rejected) = validate_and_reject(&reviewers, &diff);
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
    )
    .await?
    {
        AiReviewPublishOutcome::Published(summary) => Ok(AiReviewDrainOutcome::Published {
            run_id: run.id,
            comment_id: summary.comment_id,
        }),
        AiReviewPublishOutcome::Refused { reason } => Ok(AiReviewDrainOutcome::Refused {
            run_id: run.id,
            reason,
        }),
    }
}

async fn cancel(
    deps: &AiReviewWorkerDeps<'_>,
    run: &AiReviewRun,
    reason: &str,
) -> Result<AiReviewDrainOutcome, Error> {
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
            let follow_ups = PostgresAiReviewFollowUpRepository::new(state.db_pool.clone());
            let deps = AiReviewWorkerDeps {
                repo: None,
                runs: &runs,
                merge_requests: state.merge_requests.as_ref(),
                git_backend: state.git_backend.as_ref(),
                comments: state.commit_comments.as_ref(),
                summaries: &summaries,
                agent_tasks: state.agent_tasks.as_ref(),
                follow_ups: &follow_ups,
                executor: &executor,
                follow_up_allowed: true,
            };
            match drain_one(&deps).await {
                Ok(AiReviewDrainOutcome::Nothing) => tokio::time::sleep(DRAIN_IDLE).await,
                Ok(AiReviewDrainOutcome::Published { run_id, comment_id }) => {
                    tracing::info!(%run_id, %comment_id, "AI review run published")
                }
                Ok(AiReviewDrainOutcome::Refused { run_id, reason }) => {
                    tracing::info!(%run_id, %reason, "AI review run refused; nothing was published")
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
