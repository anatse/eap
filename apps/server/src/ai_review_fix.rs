use crate::merge_requests::resolve_branch_tip;
use crate::state::AppState;
use common::{Error, RepoId};
use uuid::Uuid;

const MAX_ATTEMPTS_PER_FINDING: i64 = 2;
// Each managed attempt already has profile and deployment resource limits.
const MAX_ATTEMPTS_PER_MR: i64 = 8;

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub(crate) struct ReviewFixCheckout {
    merge_request_id: Uuid,
    source_branch: String,
    head_sha: String,
    evidence_execution_id: Option<Uuid>,
    evidence_commands: sqlx::types::Json<Vec<Vec<String>>>,
}

pub(crate) async fn checkout_for_run(
    pool: &sqlx::PgPool,
    run_id: Uuid,
) -> Result<Option<ReviewFixCheckout>, Error> {
    sqlx::query_as(
        "SELECT mr.id AS merge_request_id, mr.source_branch, review.head_sha,
                attempt.evidence_execution_id,
                COALESCE((
                    SELECT jsonb_agg(item.value->'command' ORDER BY item.ordinality)
                    FROM jsonb_array_elements(COALESCE(evidence.manifest->'commands', '[]'::jsonb))
                         WITH ORDINALITY AS item(value, ordinality)
                    WHERE jsonb_typeof(item.value->'command') = 'array'
                ), '[]'::jsonb) AS evidence_commands
         FROM ai_review_fix_attempt attempt
         JOIN ai_review_finding finding ON finding.comment_id = attempt.finding_comment_id
         JOIN ai_review_run review ON review.id = finding.review_run_id
         JOIN merge_request mr ON mr.id = review.mr_id
         LEFT JOIN validation_execution evidence ON evidence.id = attempt.evidence_execution_id
         WHERE attempt.agent_run_id = $1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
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
    file_path: Option<String>,
    human_confirmed: bool,
    follow_up_task_id: Uuid,
}

const CURRENT_FINDINGS: &str = "
    SELECT finding.comment_id, mr.id AS mr_id, finding.fingerprint, mr.source_branch,
           mr.target_branch, review.head_sha, review.base_sha, finding.requirement_id, comment.file_path,
           finding.confirmed_at IS NOT NULL AS human_confirmed,
           follow_up.task_id AS follow_up_task_id
    FROM ai_review_run review
    JOIN merge_request mr ON mr.id = review.mr_id
    JOIN ai_review_finding finding ON finding.review_run_id = review.id
    JOIN commit_comment comment ON comment.id = finding.comment_id AND comment.mr_id = mr.id
    JOIN ai_review_follow_up follow_up ON follow_up.repo_id = review.repo_id AND follow_up.mr_id = mr.id
       AND finding.category = follow_up.category AND finding.normalized_title = follow_up.normalized_title
       AND comment.file_path = follow_up.file
    JOIN ai_review_generation generation ON generation.repo_id = review.repo_id AND generation.mr_id = mr.id
    JOIN LATERAL (SELECT ai_review_current_process_policy(
                 review.repo_id, mr.tags, review.process_id, review.process_version, review.selected_tag
             ) AS config) policy ON true
    WHERE review.repo_id = $1 AND mr.id = $2
    AND follow_up.fix_task_id IS NOT DISTINCT FROM $4::uuid
    AND ($3::uuid IS NULL OR finding.comment_id = $3)
    AND mr.target_repo_id = $1 AND mr.source_repo_id = $1 AND mr.source_branch <> mr.target_branch
    AND mr.status = 'open' AND NOT mr.is_draft
    AND comment.category = 'issue' AND comment.review_state = 'open' AND finding.severity = 'critical'
    AND review.state = 'published' AND NOT review.dry_run
    AND generation.marker_present AND generation.generation = review.generation
    AND (policy.config->>'follow_up_tasks')::boolean AND (policy.config->'auto_fix_categories') ? finding.category
    AND review.id = (
        SELECT latest.id FROM ai_review_run latest
        WHERE latest.repo_id = $1 AND latest.mr_id = mr.id AND NOT latest.dry_run
        ORDER BY latest.created_at DESC, latest.id DESC LIMIT 1
    )
    ORDER BY follow_up.created_at, comment.created_at, finding.comment_id
    FOR UPDATE OF follow_up
    FOR SHARE OF mr, review, finding, comment, generation";

async fn admission_evidence(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    repo: RepoId,
    candidate: &FixCandidate,
) -> Result<Option<Uuid>, Error> {
    let head =
        resolve_branch_tip(state.git_backend.as_ref(), repo, &candidate.source_branch).await?;
    let target =
        resolve_branch_tip(state.git_backend.as_ref(), repo, &candidate.target_branch).await?;
    let base = state
        .git_backend
        .merge_base(repo, head.clone(), target, None)
        .await?;
    if head.as_str() != candidate.head_sha || base.as_str() != candidate.base_sha {
        return Err(Error::Conflict(
            "the review head or merge base changed before fix admission".into(),
        ));
    }
    if state
        .git_backend
        .resolve_head(repo)
        .await?
        .as_deref()
        .is_none_or(|default| default == candidate.source_branch)
    {
        return Err(Error::Conflict(
            "the review fix requires a non-default source branch".into(),
        ));
    }
    if candidate.human_confirmed {
        return Ok(None);
    }
    let proof = agentgw::review_evidence::scenario_failures(&mut *tx, repo, &candidate.head_sha)
        .await?
        .into_iter()
        .find(|failure| {
            candidate.requirement_id.as_deref() == Some(failure.requirement_id.as_str())
        });
    if let Some(failure) = proof {
        return Ok(Some(failure.execution_id));
    }
    let graph = if let Some(path) = candidate.file_path.as_deref() {
        let sha = common::Oid::new(candidate.head_sha.clone())
            .map_err(|error| Error::Other(format!("invalid review head SHA: {error}")))?;
        state.git_backend.read_blob_at_path(repo, sha, ".platform/tasks.yaml").await?
            .map(|bytes| (path.to_owned(), bytes))
    } else {
        None
    };
    if let Some((path, graph)) = graph
        && let Some(execution_id) = agentgw::review_evidence::declared_check_failures(
            &mut *tx, repo, &candidate.head_sha, &graph, &path,
        ).await?.into_iter().next()
    {
        return Ok(Some(execution_id));
    }
    Err(Error::Conflict("the finding lacks confirmation or a failed declared check on its head".into()))
}

async fn cycle_allows_attempt(
    tx: &mut sqlx::PgConnection,
    repo: RepoId,
    mr_id: Uuid,
    run_id: Option<Uuid>,
) -> Result<bool, Error> {
    sqlx::query_scalar(
        "SELECT count(*) < $4 AND NOT COALESCE(bool_or(
            worker.outcome IN ('no_progress', 'review_fix_no_progress')
         ), false)
         FROM ai_review_fix_attempt attempt
         JOIN ai_review_finding finding ON finding.comment_id = attempt.finding_comment_id
         JOIN ai_review_run review ON review.id = finding.review_run_id
         JOIN agent_run worker ON worker.id = attempt.agent_run_id
         WHERE review.repo_id = $1 AND review.mr_id = $2 AND worker.id IS DISTINCT FROM $3",
    )
    .bind(repo.as_uuid())
    .bind(mr_id)
    .bind(run_id)
    .bind(MAX_ATTEMPTS_PER_MR)
    .fetch_one(tx)
    .await
    .map_err(|error| {
        Error::Other(format!(
            "failed to read the AI review fix cycle budget: {error}"
        ))
    })
}

pub(crate) async fn reconcile(
    state: &AppState,
    after: Option<Uuid>,
) -> Result<Option<Uuid>, Error> {
    let batch: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT review.mr_id, review.repo_id
         FROM ai_review_run review
         JOIN merge_request mr ON mr.id = review.mr_id
         JOIN LATERAL (SELECT ai_review_current_process_policy(
                 review.repo_id, mr.tags, review.process_id, review.process_version, review.selected_tag
             ) AS config) policy ON true
         JOIN ai_review_finding finding ON finding.review_run_id = review.id
         JOIN commit_comment comment ON comment.id = finding.comment_id
         JOIN ai_review_follow_up follow_up ON follow_up.repo_id = review.repo_id AND follow_up.mr_id = mr.id
            AND follow_up.category = finding.category AND follow_up.normalized_title = finding.normalized_title
            AND follow_up.file = comment.file_path
         WHERE ($1::uuid IS NULL OR mr.id > $1) AND mr.status = 'open' AND NOT mr.is_draft
           AND (policy.config->>'follow_up_tasks')::boolean AND (policy.config->'auto_fix_categories') ? finding.category
           AND review.state = 'published' AND NOT review.dry_run AND follow_up.fix_task_id IS NULL
           AND comment.review_state = 'open'
           AND review.id = (
               SELECT latest.id FROM ai_review_run latest
               WHERE latest.repo_id = review.repo_id AND latest.mr_id = review.mr_id AND NOT latest.dry_run
               ORDER BY latest.created_at DESC, latest.id DESC LIMIT 1
           )
           AND (finding.confirmed_at IS NOT NULL OR EXISTS (
               SELECT 1 FROM validation_execution execution
               WHERE execution.repo_id = review.repo_id AND execution.implementation_sha = review.head_sha
                 AND execution.status = 'failed'
                 AND execution.manifest->'acceptance'->>'requirement_id' = finding.requirement_id
           ) OR EXISTS (
               SELECT 1 FROM validation_execution execution
               WHERE execution.repo_id = review.repo_id AND execution.implementation_sha = review.head_sha
                 AND execution.status = 'failed'
                 AND jsonb_typeof(execution.manifest->'commands') = 'array'
                 AND jsonb_array_length(execution.manifest->'commands') > 0
           ))
         ORDER BY review.mr_id LIMIT 32",
    )
    .bind(after).fetch_all(&state.db_pool).await
    .map_err(|error| Error::Other(format!("failed to discover review fixes: {error}")))?;
    for &(mr_id, repo_id) in &batch {
        if let Err(error) = enqueue(state, RepoId::new(repo_id), mr_id, None).await {
            tracing::warn!(%repo_id, %mr_id, %error, "review fix reconciliation failed");
        }
    }
    Ok(batch.last().map(|&(mr_id, _)| mr_id))
}

pub(crate) async fn enqueue_published(state: &AppState, run_id: Uuid) -> Result<(), Error> {
    let (repo, mr_id): (Uuid, Uuid) =
        sqlx::query_as("SELECT repo_id, mr_id FROM ai_review_run WHERE id = $1")
            .bind(run_id)
            .fetch_one(&state.db_pool)
            .await
            .map_err(|error| {
                Error::Other(format!("failed to load the published review: {error}"))
            })?;
    enqueue(state, RepoId::new(repo), mr_id, None).await
}

pub(crate) async fn enqueue(
    state: &AppState,
    repo: RepoId,
    mr_id: Uuid,
    comment_id: Option<Uuid>,
) -> Result<(), Error> {
    let db_error =
        |error: sqlx::Error| Error::Other(format!("failed to enqueue the AI review fix: {error}"));
    let mut tx = metadata::ref_lock::acquire(&state.db_pool, repo.as_uuid())
        .await
        .map_err(db_error)?;
    sqlx::query("LOCK TABLE ai_review_process IN SHARE MODE")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let candidates = sqlx::query_as::<_, FixCandidate>(CURRENT_FINDINGS)
        .bind(repo.as_uuid())
        .bind(mr_id)
        .bind(comment_id)
        .bind(None::<Uuid>)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    if candidates.is_empty() || !cycle_allows_attempt(&mut tx, repo, mr_id, None).await? {
        return Ok(());
    }
    for candidate in candidates {
        match admission_evidence(state, &mut tx, repo, &candidate).await {
            Ok(_) => (),
            Err(Error::Conflict(_)) => continue,
            Err(error) => return Err(error),
        }
        let operations = state.spec.ensure_operations_change(repo).await?;
        let task_id = Uuid::new_v4();
        let (title, updated_at): (String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
            "INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject, repository_change_id, skill_tags)
             SELECT $1, repo_id, 'Fix: ' || title, description, 'high', author_subject, $3, ARRAY['coding', 'ai-review-fix']
             FROM agent_task WHERE id = $2 RETURNING title, updated_at",
        )
        .bind(task_id).bind(candidate.follow_up_task_id).bind(operations.id)
        .fetch_one(&mut *tx).await.map_err(db_error)?;
        sqlx::query(
            "UPDATE ai_review_follow_up follow_up SET fix_task_id = $1
             FROM ai_review_finding finding JOIN commit_comment comment ON comment.id = finding.comment_id
             WHERE finding.comment_id = $2 AND follow_up.repo_id = $3 AND follow_up.mr_id = $4
               AND follow_up.file = comment.file_path AND follow_up.category = finding.category
               AND follow_up.normalized_title = finding.normalized_title",
        )
            .bind(task_id).bind(candidate.comment_id).bind(repo.as_uuid()).bind(mr_id)
            .execute(&mut *tx).await.map_err(db_error)?;
        let event = crate::events::TaskStatusChanged {
            task_id: task_id.to_string(),
            repo_id: repo.as_uuid().to_string(),
            title,
            old_status: "created".into(),
            new_status: "open".into(),
            claimed_by: None,
            skill_tags: vec!["coding".into(), "ai-review-fix".into()],
            occurred_at: updated_at.to_rfc3339(),
            openspec: None,
            coding_ready: true,
        };
        let payload =
            serde_json::to_value(event).map_err(|error| Error::Other(error.to_string()))?;
        crate::outbox::record_event(
            &mut *tx,
            repo.as_uuid(),
            crate::events::TASK_STATUS_CHANGED_TOPIC,
            &task_id.to_string(),
            &payload,
        )
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)
}

pub(crate) async fn bind_attempt(
    state: &AppState,
    repo: RepoId,
    task_id: Uuid,
    run_id: Uuid,
) -> Result<(), Error> {
    let db_error =
        |error: sqlx::Error| Error::Other(format!("failed to bind the AI review fix: {error}"));
    let mut tx = metadata::ref_lock::acquire(&state.db_pool, repo.as_uuid())
        .await
        .map_err(db_error)?;
    sqlx::query("LOCK TABLE ai_review_process IN SHARE MODE")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let (mr_id, attempt_generation): (Uuid, i64) = sqlx::query_as(
        "SELECT follow_up.mr_id, task.attempt_generation
         FROM agent_task task JOIN agent_run worker
            ON worker.agent_task_id = task.id AND worker.repo_id = task.repo_id
         JOIN ai_review_follow_up follow_up ON follow_up.fix_task_id = task.id AND follow_up.repo_id = task.repo_id
         WHERE worker.id = $1 AND task.id = $2 AND task.repo_id = $3
           AND worker.harness = 'managed' AND worker.status = 'created'
           AND task.status IN ('open', 'in_progress') AND worker.repository_change_id = task.repository_change_id
           AND 'ai-review-fix' = ANY(task.skill_tags)
         FOR UPDATE OF task FOR SHARE OF worker",
    )
    .bind(run_id).bind(task_id).bind(repo.as_uuid())
    .fetch_optional(&mut *tx).await.map_err(db_error)?
    .ok_or_else(|| Error::Conflict("the run has no active review fix task".into()))?;
    let candidate = sqlx::query_as::<_, FixCandidate>(CURRENT_FINDINGS)
        .bind(repo.as_uuid())
        .bind(mr_id)
        .bind(None::<Uuid>)
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| {
            Error::Conflict("the task has no current finding permitted for an automatic fix".into())
        })?;
    if !cycle_allows_attempt(&mut tx, repo, mr_id, Some(run_id)).await? {
        return Err(Error::Conflict(
            "the merge request exhausted its fix budget or stopped without progress".into(),
        ));
    }
    let evidence = admission_evidence(state, &mut tx, repo, &candidate).await?;
    let (attempts, stopped): (i64, bool) = sqlx::query_as(
        "SELECT count(*), COALESCE(bool_or(
            attempt.applied_commit IS NOT NULL OR worker.outcome IN ('no_progress', 'review_fix_no_progress')
            OR worker.status IN ('created', 'running', 'waiting_feedback', 'waiting_human', 'waiting_external')
         ), false)
         FROM ai_review_fix_attempt attempt
         JOIN ai_review_finding finding ON finding.comment_id = attempt.finding_comment_id
         JOIN ai_review_run review ON review.id = finding.review_run_id
         JOIN agent_run worker ON worker.id = attempt.agent_run_id
         WHERE review.repo_id = $1 AND review.mr_id = $2 AND finding.fingerprint = $3 AND worker.id <> $4
           AND attempt.attempt_generation = $5",
    )
    .bind(repo.as_uuid()).bind(candidate.mr_id).bind(&candidate.fingerprint).bind(run_id).bind(attempt_generation)
    .fetch_one(&mut *tx).await.map_err(db_error)?;
    if stopped || attempts >= MAX_ATTEMPTS_PER_FINDING {
        return Err(Error::Conflict(
            "the finding already has an active or applied fix, or exhausted its attempts".into(),
        ));
    }
    let recorded = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO ai_review_fix_attempt (agent_run_id, finding_comment_id, evidence_execution_id, attempt_generation)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (agent_run_id) DO UPDATE SET agent_run_id = EXCLUDED.agent_run_id
         WHERE ai_review_fix_attempt.finding_comment_id = EXCLUDED.finding_comment_id
           AND ai_review_fix_attempt.evidence_execution_id IS NOT DISTINCT FROM EXCLUDED.evidence_execution_id
         RETURNING agent_run_id",
    )
    .bind(run_id).bind(candidate.comment_id).bind(evidence).bind(attempt_generation)
    .fetch_optional(&mut *tx).await.map_err(db_error)?;
    if recorded.is_none() {
        return Err(Error::Conflict(
            "this run was already bound to a different finding or evidence".into(),
        ));
    }
    tx.commit().await.map_err(db_error)
}
