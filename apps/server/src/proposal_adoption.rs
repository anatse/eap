//! Restart-safe continuation from an approved conversation proposal MR to
//! the durable execution plan, adopted task queue, and managed dispatcher.

use crate::{agent_tasks, merge_requests, state::AppState};
use common::{Error, Oid, RepoId};
use metadata::AgentTaskStatus;
use std::time::Duration;
use uuid::Uuid;

type ProposalRow = (
    Option<Uuid>,
    Option<Uuid>,
    Uuid,
    Option<String>,
    Uuid,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    String,
    Option<serde_json::Value>,
);

/// Reconciles one MR if it is a merged conversation proposal. Non-proposal
/// MRs are an ordinary no-op; callers can safely invoke this on every merge.
pub(crate) async fn reconcile_merged_proposal(state: &AppState, mr_id: Uuid) -> Result<(), Error> {
    let proposal: Option<ProposalRow> = sqlx::query_as(
        "SELECT sc.system_id, sc.id, cs.repo_id, COALESCE(ce.payload->>'change_slug', substring(ce.payload->>'branch' from '^agent/proposal/[^/]+/([^/]+)')), cs.id, cs.subject, \
                ce.payload->>'branch', ce.payload->>'commit', ce.payload->>'intent_sha', \
                ce.payload->>'spec_sha', mr.status, mr.merge_commit_oid, mr.target_branch, \
                (SELECT pin.payload FROM conversation_event pin WHERE pin.session_id = cs.id \
                    AND pin.kind = 'provenance' AND pin.client_event_id = 'inherited-source:v1' \
                    AND pin.payload->>'action' = 'inherited_source_pinned') \
         FROM merge_request mr \
         JOIN conversation_event ce ON ce.payload->>'merge_request_id' = mr.id::text \
         JOIN conversation_session cs ON cs.id = ce.session_id \
         LEFT JOIN spec_change sc ON sc.repo_id = cs.repo_id \
              AND sc.line_id = (SELECT id FROM system_line WHERE system_id = sc.system_id AND line_key = 'legacy') \
              AND sc.slug = COALESCE(ce.payload->>'change_slug', substring(ce.payload->>'branch' from '^agent/proposal/[^/]+/([^/]+)')) \
         WHERE mr.id = $1 AND ce.kind = 'provenance' \
           AND ce.payload->>'action' IN ('proposal_created', 'proposal_updated') \
           AND ce.payload->>'session_id' = cs.id::text \
           AND mr.source_repo_id = cs.repo_id AND mr.target_repo_id = cs.repo_id \
           AND mr.source_branch = ce.payload->>'branch' \
           AND ce.id = (SELECT latest.id FROM conversation_event latest WHERE latest.session_id = cs.id AND latest.kind = 'provenance' AND latest.payload->>'merge_request_id' = mr.id::text AND latest.payload->>'action' IN ('proposal_created', 'proposal_updated') ORDER BY latest.sequence DESC LIMIT 1)",
    )
    .bind(mr_id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| {
        Error::Other(format!(
            "failed to locate conversation proposal for merge request {mr_id}: {error}"
        ))
    })?;
    let Some((
        system_id,
        spec_change_id,
        source_repo_uuid,
        slug,
        session_id,
        subject,
        branch,
        approved_commit,
        intent_sha,
        spec_sha,
        mr_status,
        merge_commit,
        target_branch,
        inherited_source,
    )) = proposal
    else {
        return Ok(());
    };
    if mr_status != "merged" {
        return Ok(());
    }
    let repo_id = RepoId::new(source_repo_uuid);
    let Some(slug) = slug else {
        return Ok(());
    };
    let target_ref = format!("refs/heads/{target_branch}");
    if let Some(origin) = &inherited_source {
        if origin["target_ref"].as_str() != Some(target_ref.as_str())
            || origin["source_path"].as_str() == Some(format!("openspec/changes/{slug}/").as_str())
        {
            return Err(Error::Conflict("merged proposal disagrees with its pinned inherited source or target".into()));
        }
    } else {
        // The ordinary coordinator still adopts from the legacy projection.
        if state.git_backend.resolve_head(repo_id).await?.as_deref() != Some(target_branch.as_str()) {
            return Err(Error::Conflict(format!(
                "proposal queue is blocked: target {target_branch:?} requires line-aware adoption"
            )));
        }
        if system_id.is_none() {
            return Ok(());
        }
    }
    let branch = branch.ok_or_else(|| {
        Error::Conflict(format!(
            "proposal merge request {mr_id} has no recorded source branch"
        ))
    })?;
    let approved_commit = approved_commit.ok_or_else(|| {
        Error::Conflict(format!(
            "proposal merge request {mr_id} has no recorded proposal commit"
        ))
    })?;
    let intent_sha = intent_sha.ok_or_else(|| {
        Error::Conflict(format!(
            "proposal merge request {mr_id} has no recorded intent version"
        ))
    })?;
    let spec_sha = spec_sha.ok_or_else(|| {
        Error::Conflict(format!(
            "proposal merge request {mr_id} has no recorded spec version"
        ))
    })?;
    let merge_commit = merge_commit.ok_or_else(|| {
        Error::Conflict(format!(
            "merged proposal request {mr_id} has no merge commit"
        ))
    })?;

    let session = state.conversations.get_session(session_id).await?;
    let approved = state
        .conversations
        .has_version_approval(session_id, &intent_sha, &spec_sha)
        .await?;
    if session.intent_sha.as_deref() != Some(intent_sha.as_str())
        || session.spec_sha.as_deref() != Some(spec_sha.as_str())
        || !approved
    {
        return Err(Error::Conflict(format!(
            "proposal queue is blocked: merge request {mr_id} is not tied to the session's currently approved intent/spec pair"
        )));
    }

    // The branch is compared with the approved commit while it exists. A merged branch is routinely deleted
    // by the person who merged it, and that must not block the queue for good: without the branch, what is
    // checked instead is that the approved commit is part of the merge (below) and that the files the
    // proposal wrote are the same in the merge as at the approved commit.
    let branch_deleted = match merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, &branch).await {
        Ok(branch_tip) if branch_tip.as_str() != approved_commit => {
            return Err(Error::Conflict(format!(
                "proposal queue is blocked: branch {branch:?} changed after approval; approve the new proposal version"
            )));
        }
        Ok(_) => false,
        Err(Error::InvalidInput(_)) => true,
        Err(error) => return Err(error),
    };
    let approved_oid = Oid::new(approved_commit.clone()).map_err(|error| {
        Error::Other(format!(
            "stored approved proposal commit is invalid: {error}"
        ))
    })?;
    let merge_oid = Oid::new(merge_commit).map_err(|error| {
        Error::Other(format!("stored proposal merge commit is invalid: {error}"))
    })?;
    let common_ancestor = state
        .git_backend
        .merge_base(repo_id, approved_oid.clone(), merge_oid.clone(), None)
        .await?;
    if common_ancestor != approved_oid {
        return Err(Error::Conflict(format!(
            "proposal queue is blocked: approved commit {approved_commit} is not contained in merge request {mr_id}'s merge commit"
        )));
    }
    if branch_deleted || inherited_source.is_some() {
        let artifact_paths: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT ce.payload->'artifact_paths' FROM conversation_event ce \
             WHERE ce.payload->>'merge_request_id' = $1 AND ce.kind = 'provenance' AND ce.payload->>'action' = 'proposal_created' \
             ORDER BY ce.created_at DESC LIMIT 1",
        )
        .bind(mr_id.to_string())
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read the proposal's artifact list: {error}")))?
        .flatten();
        let required = ["proposal.md", "tasks.md", "scope.yaml"].map(|name| format!("openspec/changes/{slug}/{name}"));
        let recorded = artifact_paths.as_ref().and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str);
        let required = required.iter().filter(|_| inherited_source.is_some()).map(String::as_str);
        for path in recorded.chain(required) {
            let approved_blob = state.git_backend.read_blob_at_path(repo_id, approved_oid.clone(), path).await?;
            let merged_blob = state.git_backend.read_blob_at_path(repo_id, merge_oid.clone(), path).await?;
            if approved_blob != merged_blob {
                return Err(Error::Conflict(format!(
                    "proposal queue is blocked: {path} in merge request {mr_id}'s merge commit is not what was approved"
                )));
            }
        }
    }

    if inherited_source.is_some() {
        // Release execution remains fenced until the line-aware adoption path is available.
        let system_id = crate::spec_import::import_line_proposal(state, repo_id, &target_ref, &slug, &merge_oid).await?;
        sqlx::query(
            "UPDATE proposal_adoption_work work SET spec_change_id = sc.id FROM spec_change sc \
             JOIN system_line line ON line.id = sc.line_id \
             WHERE work.merge_request_id = $1 AND line.system_id = $2 AND line.line_key = $3 \
               AND sc.repo_id = $4 AND sc.slug = $5 AND sc.created_from_sha = $6",
        )
        .bind(mr_id)
        .bind(system_id)
        .bind(&target_ref)
        .bind(repo_id.as_uuid())
        .bind(&slug)
        .bind(merge_oid.as_str())
        .execute(&state.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to link imported proposal {mr_id}: {error}")))?;
        return Ok(());
    }
    let (Some(system_id), Some(spec_change_id)) = (system_id, spec_change_id) else {
        return Ok(());
    };

    state
        .spec
        .ensure_execution_plan(
            spec_change_id,
            mr_id,
            &intent_sha,
            &spec_sha,
            &approved_commit,
        )
        .await?;
    let repository_changes = state.spec.list_repository_changes(system_id, &slug).await?;
    if repository_changes.is_empty() {
        return Err(Error::Conflict(format!(
            "proposal queue is blocked: change {slug:?} has no repository scope"
        )));
    }
    // Every repository change is resolved before the first task of any of them exists: a line that cannot be placed
    // (REQ-TRB-003, REQ-TRB-004) blocks the queue with nothing adopted, so a retry cannot create "the rest".
    let mut bound_task_ids = Vec::with_capacity(repository_changes.len());
    for repository_change in &repository_changes {
        if repository_change.spec_change_id != spec_change_id {
            return Err(Error::Conflict(format!(
                "proposal queue is blocked: repository scope for {slug:?} resolved to another spec change"
            )));
        }
        let task_ids = state
            .spec
            .tasks_bound_to_repository_change(state.metadata.as_ref(), system_id, &slug, repository_change.id)
            .await
            .map_err(|error| match error {
                Error::Conflict(reason) => Error::Conflict(format!("proposal queue is blocked: {reason}")),
                other => other,
            })?;
        if task_ids.is_empty() {
            return Err(Error::Conflict(format!(
                "proposal queue is blocked: change {slug:?} has no task line bound to repository {}",
                repository_change.repo_id
            )));
        }
        bound_task_ids.push(task_ids);
    }
    // Every repository is adopted before anything is announced: the last `adopt` sees every task of the change, so a
    // dependency across repositories (REQ-TRB-005) has its edge, and its dependent is `blocked`, before the first
    // dependent could be announced as claimable.
    let mut adopted = Vec::with_capacity(repository_changes.len());
    for (repository_change, task_ids) in repository_changes.into_iter().zip(bound_task_ids) {
        let tasks = state
            .agent_tasks
            .adopt(
                spec_change_id,
                repository_change.id,
                repository_change.repo_id,
                &slug,
                &subject,
                &task_ids,
            )
            .await?;
        if tasks.is_empty() {
            return Err(Error::Conflict(format!(
                "proposal queue is blocked: change {slug:?} has no tasks to adopt for repository {}",
                repository_change.repo_id
            )));
        }
        adopted.push((repository_change, tasks));
    }
    for (repository_change, tasks) in adopted {
        state
            .spec
            .mark_repository_change_in_progress(system_id, &slug, repository_change.repo_id)
            .await?;
        for task in tasks {
            if task.status != AgentTaskStatus::Open {
                continue;
            }
            let has_unfinished_blocker: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM agent_task_dependency d \
                 JOIN agent_task blocker ON blocker.id = d.blocking_task_id \
                 WHERE d.blocked_task_id = $1 AND blocker.status <> 'done')",
            )
            .bind(task.id)
            .fetch_one(&state.db_pool)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to inspect blockers for adopted task {}: {error}",
                    task.id
                ))
            })?;
            if !has_unfinished_blocker {
                agent_tasks::publish_task_status_changed(state, &task, "created").await;
            }
        }
    }
    tracing::info!(mr_id = %mr_id, session_id = %session_id, spec_change_id = %spec_change_id, "approved proposal reconciled into execution plan and managed task queue");
    Ok(())
}

/// Scans durable merged-MR state on startup and periodically. The merge
/// outbox event is only a wake-up optimization; it is not the source of
/// truth and may have been lost while the process was down.
const WORK_BATCH: i64 = 32;
const WORK_LEASE: Duration = Duration::from_secs(300);

pub(crate) fn spawn(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(error) = reconcile_all_merged_proposals(&state).await {
                tracing::error!(%error, "proposal adoption reconciliation sweep failed");
            }
        }
    })
}

pub(crate) async fn reconcile_all_merged_proposals(state: &AppState) -> Result<(), Error> {
    let now = chrono::Utc::now();
    let lease_until = now + chrono::Duration::from_std(WORK_LEASE).unwrap_or_else(|_| chrono::Duration::minutes(5));
    let work: Vec<(Uuid, i32, bool)> = sqlx::query_as(
        "WITH due AS (\
             SELECT merge_request_id FROM proposal_adoption_work \
             WHERE (state IN ('pending', 'import_pending') AND due_at <= $1) \
                OR (state IN ('processing', 'import_processing') AND lease_until <= $1) \
             ORDER BY due_at, merge_request_id \
             FOR UPDATE SKIP LOCKED LIMIT $3\
         ) UPDATE proposal_adoption_work work \
           SET state = CASE WHEN work.state IN ('import_pending', 'import_processing') THEN 'import_processing' ELSE 'processing' END, lease_until = $2, attempts = work.attempts + 1, updated_at = $1 \
           FROM due WHERE work.merge_request_id = due.merge_request_id \
           RETURNING work.merge_request_id, work.attempts, work.state = 'import_processing'",
    )
    .bind(now)
    .bind(lease_until)
    .bind(WORK_BATCH)
    .fetch_all(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to claim proposal adoption work: {error}")))?;

    for (mr_id, attempts, importing) in work {
        process_claimed_work(state, mr_id, attempts, importing).await?;
    }
    Ok(())
}

pub(crate) async fn process_queued_proposal(state: &AppState, mr_id: Uuid) -> Result<(), Error> {
    let claimed: Option<(i32, bool)> = sqlx::query_as(
        "UPDATE proposal_adoption_work SET state = CASE WHEN state = 'import_pending' THEN 'import_processing' ELSE 'processing' END, lease_until = now() + interval '5 minutes', attempts = attempts + 1, updated_at = now() \
         WHERE merge_request_id = $1 AND state IN ('pending', 'import_pending') AND due_at <= now() RETURNING attempts, state = 'import_processing'",
    )
    .bind(mr_id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to claim proposal adoption work for {mr_id}: {error}")))?;
    if let Some((attempts, importing)) = claimed {
        process_claimed_work(state, mr_id, attempts, importing).await?;
    }
    Ok(())
}

async fn process_claimed_work(state: &AppState, mr_id: Uuid, attempts: i32, importing: bool) -> Result<(), Error> {
    let (processing, pending, blocked) = if importing {
        ("import_processing", "import_pending", "import_blocked")
    } else {
        ("processing", "pending", "blocked")
    };
    match reconcile_merged_proposal(state, mr_id).await {
        Ok(()) => {
            sqlx::query(
                "UPDATE proposal_adoption_work SET state = 'completed', lease_until = NULL, last_error = NULL, updated_at = now() WHERE merge_request_id = $1 AND state = $2",
            )
            .bind(mr_id)
            .bind(processing)
            .execute(&state.db_pool)
            .await
            .map_err(|error| Error::Other(format!("failed to complete proposal adoption work for {mr_id}: {error}")))?;
        }
        Err(error) if is_waiting_for_state_change(&error) => {
            sqlx::query(
                "UPDATE proposal_adoption_work SET state = $3, lease_until = NULL, last_error = $2, updated_at = now() WHERE merge_request_id = $1 AND state = $4",
            )
            .bind(mr_id)
            .bind(error.to_string())
            .bind(blocked)
            .bind(processing)
            .execute(&state.db_pool)
            .await
            .map_err(|store_error| Error::Other(format!("failed to hold proposal adoption work for {mr_id}: {store_error}")))?;
            tracing::warn!(%error, mr_id = %mr_id, "proposal adoption is waiting for its source state to change");
        }
        Err(error) => {
            let retry_at = chrono::Utc::now() + chrono::Duration::from_std(retry_delay(attempts)).unwrap_or_else(|_| chrono::Duration::minutes(15));
            sqlx::query(
                "UPDATE proposal_adoption_work SET state = $4, due_at = $2, lease_until = NULL, last_error = $3, updated_at = now() WHERE merge_request_id = $1 AND state = $5",
            )
            .bind(mr_id)
            .bind(retry_at)
            .bind(error.to_string())
            .bind(pending)
            .bind(processing)
            .execute(&state.db_pool)
            .await
            .map_err(|store_error| Error::Other(format!("failed to schedule proposal adoption retry for {mr_id}: {store_error}")))?;
            tracing::warn!(%error, mr_id = %mr_id, %retry_at, "proposal adoption retry scheduled");
        }
    }
    Ok(())
}

fn is_waiting_for_state_change(error: &Error) -> bool {
    match error {
        Error::Conflict(_) | Error::InvalidInput(_) | Error::NotFound(_) | Error::Unprocessable(_) | Error::Forbidden(_) | Error::NotImplemented(_) => true,
        Error::Io(_) | Error::Unavailable(_) => false,
        Error::Other(message) => !is_transient_error_text(message),
    }
}

fn is_transient_error_text(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "pool timed out",
        "timed out",
        "timeout",
        "connection reset",
        "connection closed",
        "connection refused",
        "could not resolve host",
        "network is unreachable",
        "deadlock detected",
        "serialization failure",
        "could not serialize",
        "i/o error",
        "broken pipe",
        "temporarily unavailable",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

fn retry_delay(attempts: i32) -> Duration {
    let exponent = attempts.saturating_sub(1).clamp(0, 6) as u32;
    Duration::from_secs(15_u64.saturating_mul(1_u64 << exponent).min(900))
}

#[cfg(test)]
mod tests {
    use super::{is_transient_error_text, retry_delay};
    use std::time::Duration;

    #[test]
    fn retry_delay_doubles_and_caps() {
        assert_eq!(retry_delay(1), Duration::from_secs(15));
        assert_eq!(retry_delay(2), Duration::from_secs(30));
        assert_eq!(retry_delay(7), Duration::from_secs(900));
        assert_eq!(retry_delay(100), Duration::from_secs(900));
    }

    #[test]
    fn only_transient_backend_failures_are_retried() {
        assert!(is_transient_error_text("pool timed out while waiting for an open connection"));
        assert!(is_transient_error_text("error returned from database: deadlock detected"));
        assert!(!is_transient_error_text("change target is uncertain; owner confirmation is required"));
        assert!(!is_transient_error_text("proposal commit is not contained in the merge"));
    }
}
