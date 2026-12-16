//! Unified, repository-scoped read model for one executable change.
//!
//! The read is deliberately keyed by `repository_change.id` all the way
//! through.  Titles, task names and model names are display data, never join
//! keys.  This is the first vertical slice of AIP-008: a human can ask one
//! endpoint why a change is blocked and what its attempts cost.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use common::RepoId;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const CHANGE_VIEW_ARTIFACTS_QUERY: &str = r#"SELECT p.id, p.agent_task_id, p.commit_sha,
       COALESCE(p.merge_request_id, linked.merge_request_id)::text, p.action
FROM agent_provenance p
LEFT JOIN LATERAL (
    SELECT mr_provenance.merge_request_id
    FROM agent_provenance mr_provenance
    JOIN merge_request mr ON mr.id = mr_provenance.merge_request_id
    WHERE p.commit_sha IS NOT NULL
      AND mr_provenance.repository_change_id = p.repository_change_id
      AND mr_provenance.agent_task_id = p.agent_task_id
      AND mr_provenance.repo_id = p.repo_id
      AND mr.target_repo_id = p.repo_id
      AND mr.source_branch = p.resource_ref
    ORDER BY mr_provenance.created_at DESC, mr_provenance.id DESC
    LIMIT 1
) linked ON TRUE
WHERE p.repository_change_id = $1
ORDER BY p.created_at, p.id"#;

/// The conversations tied to a change that `$3` (the reader's subject) may see: its own and the public ones, the rule of
/// `ConversationSession::is_visible_to` (REQ-DLG-018). Another person's private conversation is not listed, not even by id and title.
pub(crate) const CHANGE_VIEW_CONVERSATIONS_QUERY: &str = r#"SELECT s.id, s.title, s.status, s.updated_at::text
FROM conversation_session s
WHERE s.repo_id = $1
  AND (s.subject = $3 OR s.visibility = 'public')
  AND (
      EXISTS (
          SELECT 1 FROM conversation_event e
          WHERE e.session_id = s.id
            AND e.payload @> jsonb_build_object('repository_change_id', $2::text)
      )
      OR EXISTS (
          SELECT 1 FROM conversation_proposal_request pr
          JOIN agent_task t ON t.id = pr.agent_task_id
          WHERE pr.session_id = s.id AND t.repository_change_id = $2
      )
      OR EXISTS (
          SELECT 1
          FROM repository_change rc
          JOIN spec_execution_plan plan ON plan.spec_change_id = rc.spec_change_id
          JOIN conversation_event proposal
            ON proposal.session_id = s.id
           AND proposal.kind = 'provenance'
           AND proposal.payload->>'action' = 'proposal_created'
           AND proposal.payload->>'merge_request_id' = plan.proposal_merge_request_id::text
          WHERE rc.id = $2 AND rc.repo_id = $1
      )
  )
ORDER BY s.updated_at DESC, s.id"#;

/// Who the change waits on, and what comes next, for one kind of blocker in one state. A person is named
/// only where the platform cannot go on without one.
fn waiting_for(kind: &str, state: &str) -> (&'static str, &'static str) {
    match (kind, state) {
        ("task", "open:") => ("agent", "An agent claims the task"),
        ("task", "in_progress:") => ("agent", "Wait for the agent that holds the task to finish it"),
        ("task", "blocked:decomposition") => ("person", "Split the task into smaller ones and reopen it"),
        ("task", "blocked:clarification") => ("person", "Answer the clarification on the task page and reopen the task"),
        ("task", _) => ("person", "Look at why the task is blocked and reopen or cancel it"),
        ("review", "addressed") => ("person", "A reviewer other than the one who presented the fix resolves or dismisses the item"),
        ("review", _) => ("agent", "The author presents a fix for the item"),
        ("check", _) => ("agent", "Fix the code or the test; a rework task holds the failure"),
        ("rework_limit", _) => ("person", "Fix the failing check by hand, or raise the rework limit of the repository, then run the check again"),
        ("dev_verification", "queued" | "submitted" | "running") => ("system", "Wait for the verdict of the Dev stand"),
        ("dev_verification", _) => ("person", "Look at the Dev stand and its evidence, then start the verification again or fix the deployment"),
        _ => ("person", "Look at the object"),
    }
}

/// Names the component and both versions where the stand runs something other than what was asked for.
fn dev_verification_reason(session: &Value) -> String {
    let status = session["status"].as_str().unwrap_or("unknown");
    let (Some(desired), Some(actual)) = (session["desired_versions"].as_object(), session["actual_versions"].as_object()) else {
        return format!("Dev verification is {status}: the stand reported no versions");
    };
    let mut differences: Vec<String> = desired.iter()
        .filter(|(component, wanted)| actual.get(*component) != Some(wanted))
        .map(|(component, wanted)| format!("{component}: the stand runs {}, wanted {}", actual.get(component).and_then(Value::as_str).unwrap_or("nothing"), wanted.as_str().unwrap_or("?")))
        .collect();
    differences.extend(actual.iter().filter(|(component, _)| !desired.contains_key(*component)).map(|(component, found)| format!("{component}: the stand runs {} that was not asked for", found.as_str().unwrap_or("?"))));
    if differences.is_empty() { format!("Dev verification is {status}") } else { format!("Dev verification is {status}; {}", differences.join("; ")) }
}

pub async fn get_change_view(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, change_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), Action::Read)
        .await
    {
        return authn::forbidden(error);
    }

    type ChangeReleaseRow = (Uuid, Option<Uuid>, String, String, Option<String>, Option<String>, Option<String>, Option<String>);
    let change: Option<ChangeReleaseRow> = match sqlx::query_as(
        "SELECT id, spec_change_id, kind, status, execution_release, execution_release_at::text, execution_release_by, execution_release_reason FROM repository_change WHERE id = $1 AND repo_id = $2",
    )
    .bind(change_id)
    .bind(repo_id.as_uuid())
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(value) => value,
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    let Some((id, spec_change_id, kind, status, change_execution_release, change_execution_release_at, change_execution_release_by, change_execution_release_reason)) = change else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            "repository change not found",
        )
            .into_response();
    };

    let change_held = change_execution_release.as_deref() == Some("held");
    let tasks: Vec<Value> = match sqlx::query_as::<_, (Uuid, String, String, Option<String>, Option<Uuid>, Option<String>, Option<String>, Option<Uuid>, Option<String>)>(
        "SELECT t.id, t.title, t.status, t.claimed_by, t.merge_request_id, t.description, t.blocked_reason, t.product_process_execution_id, t.execution_release
         FROM agent_task t WHERE t.repository_change_id = $1 ORDER BY t.created_at, t.id",
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows.into_iter().map(|(task_id, title, task_status, claimed_by, mr_id, description, blocked_reason, execution_id, task_execution_release)| {
            let task_held = task_execution_release.as_deref() == Some("held");
            let effective_execution_release = if change_held || task_held { "held" } else { "released" };
            json!({"id": task_id, "title": title, "status": task_status, "claimed_by": claimed_by, "merge_request_id": mr_id, "description": description, "blocked_reason": blocked_reason, "product_process_execution_id": execution_id, "execution_release": task_execution_release.unwrap_or_else(|| "released".to_owned()), "effective_execution_release": effective_execution_release})
        }).collect(),
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    let task_dependencies: Vec<Value> = match sqlx::query_as::<_, (Uuid, Uuid, String)>(
        "SELECT d.blocked_task_id, d.blocking_task_id, blocker.status
         FROM agent_task_dependency d JOIN agent_task blocker ON blocker.id = d.blocking_task_id
         JOIN agent_task blocked ON blocked.id = d.blocked_task_id
         WHERE blocked.repository_change_id = $1 OR blocker.repository_change_id = $1
         ORDER BY d.blocked_task_id, d.blocking_task_id",
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows.into_iter().map(|(blocked_task_id, blocking_task_id, blocker_status)| json!({
            "blocked_task_id": blocked_task_id, "blocking_task_id": blocking_task_id, "blocking_status": blocker_status
        })).collect(),
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };

    let runs: Vec<Value> = match sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<Uuid>, String, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<String>)>(
        "SELECT id, agent_task_id, parent_run_id, status, harness, model_id, input_tokens, output_tokens, reported_cost_micros, usage_source
         FROM agent_run WHERE repository_change_id = $1 ORDER BY created_at, id",
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows.into_iter().map(|(run_id, task_id, parent_run_id, run_status, harness, model_id, input, output, cost, source)| json!({
            "id": run_id, "agent_task_id": task_id, "parent_run_id": parent_run_id, "status": run_status,
            "harness": harness, "model_id": model_id, "input_tokens": input, "output_tokens": output,
            "reported_cost_micros": cost, "usage_source": source
        })).collect(),
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    let usage: (i64, Option<i64>, Option<i64>, Option<i64>, i64, i64, i64) = match sqlx::query_as(
        "SELECT count(*), CASE WHEN count(input_tokens) = count(*) THEN sum(input_tokens)::bigint END,
                CASE WHEN count(output_tokens) = count(*) THEN sum(output_tokens)::bigint END,
                CASE WHEN count(reported_cost_micros) = count(*) THEN sum(reported_cost_micros)::bigint END,
                count(input_tokens), count(output_tokens), count(reported_cost_micros)
         FROM agent_run WHERE repository_change_id = $1",
    )
    .bind(id)
    .fetch_one(&state.db_pool)
    .await
    {
        Ok(value) => value,
        Err(error) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                error.to_string(),
            )
                .into_response();
        }
    };

    let artifacts: Vec<Value> = match sqlx::query_as::<
        _,
        (Uuid, Option<Uuid>, Option<String>, Option<String>, String),
    >(
        CHANGE_VIEW_ARTIFACTS_QUERY,
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .map(|(provenance_id, task_id, commit_sha, mr_id, action)| {
                json!({
                    "id": provenance_id, "agent_task_id": task_id, "commit_sha": commit_sha,
                    "merge_request_id": mr_id, "action": action
                })
            })
            .collect(),
        Err(error) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                error.to_string(),
            )
                .into_response();
        }
    };
    let artifact_shas: Vec<String> = artifacts
        .iter()
        .filter_map(|artifact| {
            artifact
                .get("commit_sha")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    let checks: Vec<Value> = match sqlx::query_as::<_, (Uuid, String, String, Option<String>, String, Option<String>)>(
        "SELECT id, sha, context, conclusion, status, target_url FROM mr_status_check
         WHERE repo_id = $1 AND sha = ANY($2::text[]) ORDER BY updated_at, id",
    ).bind(repo_id.as_uuid()).bind(&artifact_shas).fetch_all(&state.db_pool).await {
        Ok(rows) => rows.into_iter().map(|(check_id, sha, context, conclusion, check_status, target_url)| json!({
            "id": check_id, "sha": sha, "context": context, "status": check_status, "conclusion": conclusion, "target_url": target_url
        })).collect(),
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    let merge_requests: Vec<Value> =
        match sqlx::query_as::<_, (Uuid, String, String, String, String, Option<String>)>(
            "WITH linked AS (
             SELECT merge_request_id AS id FROM agent_provenance
             WHERE repository_change_id = $1 AND merge_request_id IS NOT NULL
             UNION
             SELECT merge_request_id AS id FROM agent_task
             WHERE repository_change_id = $1 AND merge_request_id IS NOT NULL
         )
         SELECT mr.id, mr.title, mr.status, mr.target_branch, mr.source_branch, mr.merge_commit_oid
         FROM merge_request mr JOIN linked ON linked.id = mr.id
         ORDER BY mr.created_at, mr.id",
        )
        .bind(id)
        .fetch_all(&state.db_pool)
        .await
        {
            Ok(rows) => rows
                .into_iter()
                .map(
                    |(mr_id, title, mr_status, target_branch, source_branch, merge_commit_oid)| {
                        json!({
                            "id": mr_id, "title": title, "status": mr_status,
                            "target_branch": target_branch, "source_branch": source_branch,
                            "merge_commit_oid": merge_commit_oid
                        })
                    },
                )
                .collect(),
            Err(error) => {
                return (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    error.to_string(),
                )
                    .into_response();
            }
        };
    let checkpoints: Vec<Value> = match sqlx::query_as::<_, (Uuid, Uuid, Uuid, String, String, String)>(
        "SELECT c.id, c.run_id, c.task_id, c.state, c.manifest_hash, c.created_at::text
         FROM agent_checkpoint c JOIN agent_run r ON r.id = c.run_id
         WHERE r.repository_change_id = $1 ORDER BY c.created_at, c.id",
    ).bind(id).fetch_all(&state.db_pool).await {
        Ok(rows) => rows.into_iter().map(|(checkpoint_id, run_id, task_id, checkpoint_state, manifest_hash, created_at)| json!({
            "id": checkpoint_id, "run_id": run_id, "task_id": task_id,
            "state": checkpoint_state, "manifest_hash": manifest_hash, "created_at": created_at
        })).collect(),
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    let dev_evidence: Vec<Value> = if let Some(spec_change_id) = spec_change_id {
        match sqlx::query_as::<_, (Uuid, Uuid, String, String, Value, Option<Value>, Value, Value)>(
            "SELECT d.id, d.execution_plan_id, d.environment, d.status, d.desired_versions,
                    d.actual_versions, d.desired_parameters, d.evidence
             FROM dev_verification_session d JOIN spec_execution_plan p ON p.id = d.execution_plan_id
             WHERE p.spec_change_id = $1 AND d.repo_id = $2 ORDER BY d.created_at, d.id",
        ).bind(spec_change_id).bind(repo_id.as_uuid()).fetch_all(&state.db_pool).await {
            Ok(rows) => rows.into_iter().map(|(session_id, plan_id, environment, session_status, desired_versions, actual_versions, desired_parameters, evidence)| json!({
                "id": session_id, "execution_plan_id": plan_id, "environment": environment,
                "status": session_status, "desired_versions": desired_versions,
                "actual_versions": actual_versions, "desired_parameters": desired_parameters,
                "evidence": evidence
            })).collect(),
            Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        }
    } else {
        Vec::new()
    };
    let sessions: Vec<Value> = match sqlx::query_as::<_, (Uuid, Option<String>, String, String)>(
        CHANGE_VIEW_CONVERSATIONS_QUERY,
    ).bind(repo_id.as_uuid()).bind(id).bind(&claims.subject).fetch_all(&state.db_pool).await {
        Ok(rows) => rows.into_iter().map(|(session_id, title, session_status, updated_at)| json!({
            "id": session_id, "title": title, "status": session_status, "updated_at": updated_at
        })).collect(),
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    // A task stopped for decomposition (REQ-ACI-017) is shown with the request its chain wrote --
    // the summary of the run that stopped it -- and that run, so a person can read the trace.
    let mut blockers: Vec<Value> = match sqlx::query_as::<_, (String, String, String, Option<Uuid>, String)>(
        "SELECT 'task'::text, t.id::text,
                CASE WHEN t.status = 'blocked' AND t.blocked_reason = 'decomposition' THEN COALESCE(stop.summary, 'task needs decomposition')
                     WHEN t.status = 'blocked' THEN 'task is blocked: ' || t.blocked_reason
                     ELSE 'task status is ' || t.status END,
                stop.id, t.status || ':' || COALESCE(t.blocked_reason, '')
         FROM agent_task t
         LEFT JOIN LATERAL (
             SELECT r.id, r.summary FROM agent_run r
             WHERE r.agent_task_id = t.id AND r.outcome = 'needs_decomposition'
             ORDER BY r.created_at DESC, r.id DESC LIMIT 1
         ) stop ON t.blocked_reason = 'decomposition'
         WHERE t.repository_change_id = $1 AND t.status IN ('open', 'in_progress', 'blocked')
         UNION ALL
         SELECT 'review'::text, c.id::text, 'unresolved blocking review item', NULL::uuid, COALESCE(c.review_state, 'open')
         FROM commit_comment c JOIN agent_task t ON t.merge_request_id = c.mr_id
         WHERE t.repository_change_id = $1 AND c.category = 'issue' AND c.severity = 'blocking'
           AND (c.review_state IS NULL OR c.review_state IN ('open', 'addressed'))
         ORDER BY 1, 2",
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .map(|(kind, ref_id, reason, run_id, state)| {
                let (waiting_on, next_action) = waiting_for(&kind, &state);
                json!({"kind": kind, "id": ref_id, "reason": reason, "run_id": run_id, "waiting_on": waiting_on, "next_action": next_action})
            })
            .collect(),
        Err(error) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                error.to_string(),
            )
                .into_response();
        }
    };
    let candidate_sha = artifacts.iter().rev().find_map(|artifact| {
        artifact.get("commit_sha").and_then(Value::as_str)
            .filter(|_| artifact.get("merge_request_id").and_then(Value::as_str).is_some())
            .map(str::to_owned)
    });
    let required_scenario_checks = match crate::mvp_acceptance::required_scenario_checks(
        &state, repo_id, id, candidate_sha.as_deref(),
    ).await {
        Ok(checks) => checks,
        Err(error) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    blockers.extend(checks.iter().filter(|check| {
        check.get("sha").and_then(Value::as_str) == candidate_sha.as_deref()
            && (check.get("status").and_then(Value::as_str) != Some("completed")
                || check.get("conclusion").and_then(Value::as_str) != Some("success"))
    }).map(|check| {
        let (waiting_on, next_action) = waiting_for("check", "failed");
        json!({"kind": "check", "id": check["id"], "reason": format!("required check {} is {}", check["context"].as_str().unwrap_or("unknown"), check["conclusion"].as_str().unwrap_or("pending")), "waiting_on": waiting_on, "next_action": next_action})
    }));
    blockers.extend(required_scenario_checks.iter().filter(|scenario| scenario.status != "passed").map(|scenario| {
        let waiting_on = if scenario.status == "pending" { "system" } else { "agent" };
        json!({
            "kind": "required_scenario", "id": scenario.context,
            "reason": format!("required scenario {} ({}) is {} on selected SHA {}", scenario.scenario_name, scenario.requirement_id, scenario.status, candidate_sha.as_deref().unwrap_or("unknown")),
            "run_id": null, "waiting_on": waiting_on,
            "next_action": if scenario.status == "pending" { "Wait for the acceptance check to finish" } else { "Run the required acceptance check for the selected SHA" }
        })
    }));
    // A check that failed so often in a row that the repository's limit stopped the rework tasks is for a person.
    let failing_contexts: Vec<String> = checks.iter().filter(|check| {
        check.get("sha").and_then(Value::as_str) == candidate_sha.as_deref()
            && (check.get("status").and_then(Value::as_str) != Some("completed")
                || check.get("conclusion").and_then(Value::as_str) != Some("success"))
    }).filter_map(|check| check.get("context").and_then(Value::as_str).map(str::to_string)).collect();
    if !failing_contexts.is_empty() {
        let stops: Vec<(String, i32)> = sqlx::query_as("SELECT context, consecutive FROM agent_rework_stop WHERE repo_id = $1 AND context = ANY($2::text[]) ORDER BY context")
            .bind(repo_id.as_uuid()).bind(&failing_contexts).fetch_all(&state.db_pool).await.unwrap_or_default();
        for (context, consecutive) in stops {
            let (waiting_on, next_action) = waiting_for("rework_limit", "stopped");
            blockers.push(json!({"kind": "rework_limit", "id": context, "reason": format!("the rework limit is reached for {context}: {consecutive} tasks in a row, no new one is made"), "run_id": null, "waiting_on": waiting_on, "next_action": next_action}));
        }
    }
    // The latest Dev verification is a blocker until the stand is shown to run what was asked for.
    if let Some(session) = dev_evidence.last().filter(|session| session["status"] != "succeeded") {
        let session_status = session["status"].as_str().unwrap_or("unknown");
        let (waiting_on, next_action) = waiting_for("dev_verification", session_status);
        blockers.push(json!({"kind": "dev_verification", "id": session["id"], "reason": dev_verification_reason(session), "run_id": null, "waiting_on": waiting_on, "next_action": next_action}));
    }

    Json(json!({
        "id": id, "repo_id": repo_id.as_uuid(), "spec_change_id": spec_change_id,
        "kind": kind, "status": status,
        "execution_release": change_execution_release.unwrap_or_else(|| "released".to_owned()),
        "execution_release_at": change_execution_release_at,
        "execution_release_by": change_execution_release_by,
        "execution_release_reason": change_execution_release_reason,
        "tasks": tasks, "task_dependencies": task_dependencies, "runs": runs,
        "artifacts": artifacts, "merge_requests": merge_requests, "checkpoints": checkpoints,
        "conversations": sessions, "blockers": blockers,
        "usage": {"attempts": usage.0, "input_tokens": usage.1, "output_tokens": usage.2, "reported_cost_micros": usage.3,
                   "input_tokens_reported": usage.4 == usage.0, "output_tokens_reported": usage.5 == usage.0,
                   "cost_reported": usage.6 == usage.0},
        "checks": checks, "required_scenario_checks": required_scenario_checks, "dev_evidence": dev_evidence
    })).into_response()
}
