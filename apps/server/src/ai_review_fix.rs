use crate::merge_requests::resolve_branch_tip;
use crate::state::AppState;
use common::{Error, RepoId};
use uuid::Uuid;

const MAX_ATTEMPTS_PER_FINDING: i64 = 2;

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub(crate) struct ReviewFixCheckout {
    merge_request_id: Uuid,
    source_branch: String,
    head_sha: String,
}

pub(crate) async fn checkout_for_run(pool: &sqlx::PgPool, run_id: Uuid) -> Result<Option<ReviewFixCheckout>, Error> {
    sqlx::query_as(
        "SELECT mr.id AS merge_request_id, mr.source_branch, review.head_sha
         FROM ai_review_fix_attempt attempt
         JOIN ai_review_finding finding ON finding.comment_id = attempt.finding_comment_id
         JOIN ai_review_run review ON review.id = finding.review_run_id
         JOIN merge_request mr ON mr.id = review.mr_id
         WHERE attempt.agent_run_id = $1",
    ).bind(run_id).fetch_optional(pool).await
        .map_err(|error| Error::Other(format!("failed to load the review fix checkout: {error}")))
}

#[derive(sqlx::FromRow)]
struct FixCandidate {
    comment_id: Uuid,
    mr_id: Uuid,
    fingerprint: String,
    source_branch: String,
    target_branch: String,
    head_sha: String,
    base_sha: String,
    requirement_id: Option<String>,
    human_confirmed: bool,
}

pub(crate) async fn bind_attempt(
    state: &AppState,
    repo: RepoId,
    task_id: Uuid,
    run_id: Uuid,
) -> Result<(), Error> {
    let db_error = |error: sqlx::Error| Error::Other(format!("failed to bind the AI review fix: {error}"));
    let mut tx = metadata::ref_lock::acquire(&state.db_pool, repo.as_uuid()).await.map_err(db_error)?;
    let candidate: Option<FixCandidate> = sqlx::query_as(
        "SELECT finding.comment_id, mr.id AS mr_id, finding.fingerprint, mr.source_branch,
                mr.target_branch, review.head_sha, review.base_sha, finding.requirement_id,
                finding.confirmed_at IS NOT NULL AS human_confirmed
         FROM agent_run worker
         JOIN agent_task task ON task.id = worker.agent_task_id AND task.repo_id = worker.repo_id
         JOIN ai_review_follow_up follow_up ON follow_up.task_id = task.id AND follow_up.repo_id = task.repo_id
         JOIN merge_request mr ON mr.id = follow_up.mr_id
         JOIN ai_review_run review ON review.mr_id = mr.id AND review.repo_id = task.repo_id
         JOIN ai_review_finding finding ON finding.review_run_id = review.id
            AND finding.category = follow_up.category AND finding.normalized_title = follow_up.normalized_title
         JOIN commit_comment comment ON comment.id = finding.comment_id AND comment.file_path = follow_up.file
         JOIN ai_review_generation generation ON generation.repo_id = review.repo_id AND generation.mr_id = mr.id
         JOIN ai_review_rule rule ON rule.repo_id = review.repo_id
         WHERE worker.id = $1 AND task.id = $2 AND task.repo_id = $3
           AND worker.harness = 'managed' AND worker.status = 'created'
           AND 'ai-review-fix' = ANY(task.skill_tags) AND task.status IN ('open', 'in_progress')
           AND mr.target_repo_id = $3 AND mr.source_repo_id = $3 AND mr.source_branch <> mr.target_branch
           AND mr.status = 'open' AND NOT mr.is_draft
           AND comment.category = 'issue' AND comment.review_state = 'open'
           AND review.state = 'published' AND NOT review.dry_run
           AND generation.marker_present AND generation.generation = review.generation
           AND rule.enabled AND rule.follow_up_tasks AND finding.category = ANY(rule.auto_fix_categories)
           AND (
               (rule.trigger_mode = 'title' AND review.process_id IS NULL AND mr.title ILIKE '%AI Review%')
               OR
               (rule.trigger_mode = 'tags' AND review.process_id IS NOT NULL AND review.selected_tag = ANY(mr.tags))
           )
           AND review.id = (
               SELECT latest.id FROM ai_review_run latest
               WHERE latest.repo_id = $3 AND latest.mr_id = mr.id AND NOT latest.dry_run
               ORDER BY latest.created_at DESC, latest.id DESC LIMIT 1
           )
         FOR UPDATE OF task
         FOR SHARE OF worker, follow_up, mr, review, finding, comment, generation, rule",
    )
    .bind(run_id).bind(task_id).bind(repo.as_uuid())
    .fetch_optional(&mut *tx).await.map_err(db_error)?;
    let Some(candidate) = candidate else {
        return Err(Error::Conflict("the task has no current finding permitted for an automatic fix".into()));
    };
    let head = resolve_branch_tip(state.git_backend.as_ref(), repo, &candidate.source_branch).await?;
    let target = resolve_branch_tip(state.git_backend.as_ref(), repo, &candidate.target_branch).await?;
    let base = state.git_backend.merge_base(repo, head.clone(), target, None).await?;
    if head.as_str() != candidate.head_sha || base.as_str() != candidate.base_sha {
        return Err(Error::Conflict("the review head or merge base changed before fix admission".into()));
    }
    if state.git_backend.resolve_head(repo).await?.as_deref()
        .is_none_or(|default| default == candidate.source_branch)
    {
        return Err(Error::Conflict("the review fix requires a non-default source branch".into()));
    }
    let evidence = if candidate.human_confirmed {
        None
    } else {
        let proof = agentgw::review_evidence::scenario_failures(&mut *tx, repo, &candidate.head_sha)
            .await?.into_iter().find(|failure| {
                candidate.requirement_id.as_deref() == Some(failure.requirement_id.as_str())
            });
        Some(proof.ok_or_else(|| Error::Conflict("the finding lacks confirmation or a failed scenario on its head".into()))?.execution_id)
    };
    let (attempts, stopped): (i64, bool) = sqlx::query_as(
        "SELECT count(*), COALESCE(bool_or(
            attempt.applied_commit IS NOT NULL OR worker.outcome = 'review_fix_no_progress'
            OR worker.status IN ('created', 'running', 'waiting_feedback', 'waiting_human', 'waiting_external')
         ), false)
         FROM ai_review_fix_attempt attempt
         JOIN ai_review_finding finding ON finding.comment_id = attempt.finding_comment_id
         JOIN ai_review_run review ON review.id = finding.review_run_id
         JOIN agent_run worker ON worker.id = attempt.agent_run_id
         WHERE review.repo_id = $1 AND review.mr_id = $2 AND finding.fingerprint = $3 AND worker.id <> $4",
    )
    .bind(repo.as_uuid()).bind(candidate.mr_id).bind(&candidate.fingerprint).bind(run_id)
    .fetch_one(&mut *tx).await.map_err(db_error)?;
    if stopped || attempts >= MAX_ATTEMPTS_PER_FINDING {
        return Err(Error::Conflict("the finding already has an active or applied fix, or exhausted its attempts".into()));
    }
    let recorded = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO ai_review_fix_attempt (agent_run_id, finding_comment_id, evidence_execution_id)
         VALUES ($1, $2, $3)
         ON CONFLICT (agent_run_id) DO UPDATE SET agent_run_id = EXCLUDED.agent_run_id
         WHERE ai_review_fix_attempt.finding_comment_id = EXCLUDED.finding_comment_id
           AND ai_review_fix_attempt.evidence_execution_id IS NOT DISTINCT FROM EXCLUDED.evidence_execution_id
         RETURNING agent_run_id",
    )
    .bind(run_id).bind(candidate.comment_id).bind(evidence)
    .fetch_optional(&mut *tx).await.map_err(db_error)?;
    if recorded.is_none() {
        return Err(Error::Conflict("this run was already bound to a different finding or evidence".into()));
    }
    tx.commit().await.map_err(db_error)
}
