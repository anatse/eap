//! Restart-safe continuation from an approved conversation proposal MR to
//! the durable execution plan, adopted task queue, and managed dispatcher.

use crate::{agent_tasks, merge_requests, state::AppState};
use common::{Error, Oid, RepoId};
use metadata::AgentTaskStatus;
use std::time::Duration;
use uuid::Uuid;

type ProposalRow = (
    Uuid,
    Uuid,
    Uuid,
    String,
    Uuid,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
);

/// Reconciles one MR if it is a merged conversation proposal. Non-proposal
/// MRs are an ordinary no-op; callers can safely invoke this on every merge.
pub(crate) async fn reconcile_merged_proposal(state: &AppState, mr_id: Uuid) -> Result<(), Error> {
    let proposal: Option<ProposalRow> = sqlx::query_as(
        "SELECT sc.system_id, sc.id, cs.repo_id, sc.slug, cs.id, cs.subject, \
                ce.payload->>'branch', ce.payload->>'commit', ce.payload->>'intent_sha', \
                ce.payload->>'spec_sha', mr.status, mr.merge_commit_oid \
         FROM merge_request mr \
         JOIN conversation_event ce ON ce.payload->>'merge_request_id' = mr.id::text \
         JOIN conversation_session cs ON cs.id = ce.session_id \
         JOIN spec_change sc ON sc.repo_id = cs.repo_id \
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
    )) = proposal
    else {
        return Ok(());
    };
    if mr_status != "merged" {
        return Ok(());
    }
    let repo_id = RepoId::new(source_repo_uuid);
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
    let merge_commit_hex = merge_commit.clone();
    let merge_oid = Oid::new(merge_commit).map_err(|error| {
        Error::Other(format!("stored proposal merge commit is invalid: {error}"))
    })?;
    let common_ancestor = state
        .git_backend
        .merge_base(repo_id, approved_oid.clone(), merge_oid, None)
        .await?;
    if common_ancestor != approved_oid {
        return Err(Error::Conflict(format!(
            "proposal queue is blocked: approved commit {approved_commit} is not contained in merge request {mr_id}'s merge commit"
        )));
    }
    if branch_deleted {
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
        let merge_at = Oid::new(merge_commit_hex.clone()).map_err(|error| Error::Other(format!("stored proposal merge commit is invalid: {error}")))?;
        for path in artifact_paths.as_ref().and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str) {
            let approved_blob = state.git_backend.read_blob_at_path(repo_id, approved_oid.clone(), path).await?;
            let merged_blob = state.git_backend.read_blob_at_path(repo_id, merge_at.clone(), path).await?;
            if approved_blob != merged_blob {
                return Err(Error::Conflict(format!(
                    "proposal queue is blocked: {path} in merge request {mr_id}'s merge commit is not what was approved"
                )));
            }
        }
    }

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
    let merge_requests: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT mr.id FROM merge_request mr \
         JOIN conversation_event ce ON ce.payload->>'merge_request_id' = mr.id::text \
         WHERE mr.status = 'merged' AND ce.kind = 'provenance' \
           AND ce.payload->>'action' = 'proposal_created' \
         ORDER BY mr.id",
    )
    .fetch_all(&state.db_pool)
    .await
    .map_err(|error| {
        Error::Other(format!(
            "failed to list merged conversation proposals: {error}"
        ))
    })?;
    for mr_id in merge_requests {
        if let Err(error) = reconcile_merged_proposal(state, mr_id).await {
            tracing::warn!(%error, mr_id = %mr_id, "merged proposal has not yet reached the managed dispatcher; reconciliation will retry");
        }
    }
    Ok(())
}
