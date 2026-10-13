//! `GET /systems/{id}/spec/trace` -- the read-model behind the spec page's
//! relation inspector (spec-reading-view 2.3, REQ-SVW-003/005, D3-A).
//!
//! Three questions, one endpoint:
//! - `?change=<slug>&task=<number>`: the trace of one `tasks.md` line -- its
//!   source, the repositories it was adopted into, the runs that worked on
//!   it (the model that actually ran), its Merge Requests and their checks;
//! - `?change=<slug>`: the verdict of every task of the change in one answer
//!   (design D6) -- the table's red/green filter, without one call, and one
//!   rebuild of the change trace, per row. Same function as the per-task
//!   answer, so the two cannot disagree;
//! - `?requirement=REQ-...`: where one requirement is written and which
//!   changes and tasks touch it.
//!
//! The repository part of a change is not computed here: it comes from
//! [`agentgw::change_trace::read_change_trace`], the same function the MCP
//! tool `get_change_trace` calls. Rights are the ones of `get_spec_change`
//! (`authorize_system_read`) plus the per-repository read filter that
//! function applies.
//!
//! **Red/green (D4-A) is read from `mr_status_check` records only**, never
//! from the text of a task or its evidence: green = every check run of the
//! head commit of the task's Merge Request is completed with `success`; red
//! = at least one completed with `failure` or `timed_out`; otherwise `none`.

use crate::merge_requests::resolve_branch_tip;
use crate::role_bindings::error_response;
use crate::spec_api::authorize_system_read;
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use common::{Error, OrgId, RepoId};
use metadata::{CheckConclusion, CheckRun, CheckStatus, SystemRepositoryRole};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct TraceQuery {
    requirement: Option<String>,
    change: Option<String>,
    task: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Green,
    Red,
    None,
}

/// D4-A. A check that has not completed, or finished `neutral`, `cancelled`,
/// `action_required` or `stale`, is neither a success nor a failure: it keeps
/// the verdict from being green, and does not make it red.
pub(crate) fn verdict_of(checks: &[CheckRun]) -> Verdict {
    let failed = |c: &CheckRun| c.status == CheckStatus::Completed && matches!(c.conclusion, Some(CheckConclusion::Failure | CheckConclusion::TimedOut));
    let succeeded = |c: &CheckRun| c.status == CheckStatus::Completed && c.conclusion == Some(CheckConclusion::Success);
    if checks.iter().any(failed) {
        Verdict::Red
    } else if !checks.is_empty() && checks.iter().all(succeeded) {
        Verdict::Green
    } else {
        Verdict::None
    }
}

#[derive(Debug, Serialize)]
struct SourceRef {
    repo_id: Uuid,
    path: String,
    commit: String,
}

#[derive(Debug, Serialize)]
struct CheckView {
    context: String,
    status: &'static str,
    conclusion: Option<&'static str>,
    target_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct MergeRequestView {
    id: Uuid,
    title: String,
    status: &'static str,
    source_branch: String,
    /// The commit whose checks decide the verdict; `None` when neither the branch tip nor a recorded commit is known.
    head_sha: Option<String>,
    /// `branch_tip` (the branch still exists) or `recorded` (the last commit the platform saw an agent push to it).
    head_sha_source: Option<&'static str>,
    checks: Vec<CheckView>,
    verdict: Verdict,
}

#[derive(Debug, Serialize)]
struct RunView {
    id: Uuid,
    status: String,
    harness: String,
    /// The model the run actually used, from the run record -- not the model the task line declares.
    model_id: Option<String>,
    outcome: Option<String>,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    finished_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Serialize)]
struct AcceptedTaskView {
    id: Uuid,
    status: String,
    claimed_by: Option<String>,
    completed_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Serialize)]
struct TaskRepositoryTrace {
    repo_id: Uuid,
    repository_change_id: Uuid,
    status: String,
    /// `None` when the line was never adopted into this repository.
    accepted_task: Option<AcceptedTaskView>,
    runs: Vec<RunView>,
    merge_requests: Vec<MergeRequestView>,
    /// Verdict of the task's newest Merge Request that is not closed.
    verdict: Verdict,
}

#[derive(Debug, Serialize)]
struct ChangeRef {
    slug: String,
    title: Option<String>,
    archived: bool,
}

#[derive(Debug, Serialize)]
struct TaskTrace {
    kind: &'static str,
    change: ChangeRef,
    task: spec::ChangeTask,
    source: SourceRef,
    repositories: Vec<TaskRepositoryTrace>,
    verdict: Verdict,
}

#[derive(Debug, Serialize)]
struct TaskVerdict {
    number: Option<String>,
    verdict: Verdict,
}

#[derive(Debug, Serialize)]
struct ChangeVerdicts {
    kind: &'static str,
    change: ChangeRef,
    /// One entry per line of `tasks.md`, in file order; a line that was never adopted is `none`.
    tasks: Vec<TaskVerdict>,
}

#[derive(Debug, Serialize)]
struct RequirementView {
    id: String,
    name: String,
    capability_key: String,
    is_stable: bool,
}

#[derive(Debug, Serialize)]
struct TouchingTask {
    number: Option<String>,
    done: bool,
    description: String,
}

#[derive(Debug, Serialize)]
struct TouchingChange {
    slug: String,
    title: Option<String>,
    archived: bool,
    operations: Vec<String>,
    tasks: Vec<TouchingTask>,
}

#[derive(Debug, Serialize)]
struct RequirementTrace {
    kind: &'static str,
    requirement: RequirementView,
    source: SourceRef,
    changes: Vec<TouchingChange>,
}

pub async fn get_spec_trace(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<TraceQuery>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system_read(&state, &headers, system_id).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let answer = match (query.requirement, query.change, query.task) {
        (Some(requirement), None, None) => requirement_trace(&state, system_id, &requirement).await.map(|t| Json(t).into_response()),
        (None, Some(change), Some(task)) => task_trace(&state, &claims, system_id, &change, &task).await.map(|t| Json(t).into_response()),
        (None, Some(change), None) => change_verdicts(&state, &claims, system_id, &change).await.map(|t| Json(t).into_response()),
        _ => Err(Error::InvalidInput("ask for ?requirement=REQ-…, ?change=<slug>&task=<number> or ?change=<slug>".into())),
    };
    match answer {
        Ok(response) => response,
        Err(Error::InvalidInput(message)) => (StatusCode::BAD_REQUEST, message).into_response(),
        Err(e) => error_response(e),
    }
}

async fn task_trace(state: &AppState, claims: &auth::Claims, system_id: OrgId, slug: &str, number: &str) -> Result<TaskTrace, Error> {
    let trace = read_trace(state, claims, system_id, slug).await?;
    let change = state.spec.get_change(system_id.as_uuid(), slug).await?.ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))?;
    let line = change.tasks.iter().find(|t| t.number.as_deref() == Some(number)).cloned().ok_or_else(|| Error::NotFound(format!("task {number:?} in change {slug:?}")))?;

    let repositories = task_repositories(state, &trace, &line, true).await?;
    let verdict = task_verdict(&repositories);
    Ok(TaskTrace {
        kind: "task",
        change: ChangeRef { slug: change.slug.clone(), title: change.title.clone(), archived: change.archived_at.is_some() },
        task: line,
        source: SourceRef { repo_id: change.source_repo_id.as_uuid(), path: format!("openspec/changes/{}/tasks.md", change.slug), commit: change.created_from_sha.clone() },
        repositories,
        verdict,
    })
}

/// The verdict of every task line of a change (design D6). The change trace is read once; each task goes
/// through the same [`task_repositories`] and [`task_verdict`] as the per-task answer, without its runs.
async fn change_verdicts(state: &AppState, claims: &auth::Claims, system_id: OrgId, slug: &str) -> Result<ChangeVerdicts, Error> {
    let trace = read_trace(state, claims, system_id, slug).await?;
    let change = state.spec.get_change(system_id.as_uuid(), slug).await?.ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))?;
    let mut tasks = Vec::with_capacity(change.tasks.len());
    for line in &change.tasks {
        let repositories = task_repositories(state, &trace, line, false).await?;
        tasks.push(TaskVerdict { number: line.number.clone(), verdict: task_verdict(&repositories) });
    }
    Ok(ChangeVerdicts { kind: "change", change: ChangeRef { slug: change.slug.clone(), title: change.title.clone(), archived: change.archived_at.is_some() }, tasks })
}

async fn read_trace(state: &AppState, claims: &auth::Claims, system_id: OrgId, slug: &str) -> Result<agentgw::GetChangeTraceOutput, Error> {
    let source = agentgw::change_trace::ChangeTraceSource { spec: &state.spec, agent_tasks: state.agent_tasks.as_ref(), authorizer: state.authorizer.as_ref(), db_pool: &state.db_pool };
    agentgw::change_trace::read_change_trace(&source, claims, system_id.as_uuid(), slug).await?.ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))
}

/// What the platform holds about one task line in every repository of the change. `with_runs` is off for the
/// batch answer, which only needs verdicts.
async fn task_repositories(state: &AppState, trace: &agentgw::GetChangeTraceOutput, line: &spec::ChangeTask, with_runs: bool) -> Result<Vec<TaskRepositoryTrace>, Error> {
    let mut repositories = Vec::new();
    for repository in &trace.repositories {
        let accepted = repository.tasks.iter().find(|t| t.spec_change_task_id.is_some() && t.spec_change_task_id == line.id);
        let mut runs = Vec::new();
        let mut merge_requests = Vec::new();
        if let Some(task) = accepted {
            if with_runs {
                runs = task_runs(state, task.id).await?;
            }
            let mut mr_ids: Vec<Uuid> = Vec::new();
            for artifact in repository.artifacts.iter().filter(|a| a.agent_task_id == Some(task.id)) {
                if let Some(mr) = artifact.merge_request_id.filter(|mr| !mr_ids.contains(mr)) {
                    mr_ids.push(mr);
                }
            }
            for mr_id in mr_ids {
                merge_requests.push(merge_request_view(state, repository.repo_id, task.id, mr_id).await?);
            }
        }
        // The verdict belongs to the newest Merge Request that is still a candidate.
        let verdict = merge_requests.iter().rev().find(|mr| mr.status != "closed").map_or(Verdict::None, |mr| mr.verdict);
        repositories.push(TaskRepositoryTrace {
            repo_id: repository.repo_id,
            repository_change_id: repository.repository_change_id,
            status: repository.status.clone(),
            accepted_task: accepted.map(|t| AcceptedTaskView { id: t.id, status: t.status.clone(), claimed_by: t.claimed_by.clone(), completed_at: t.completed_at }),
            runs,
            merge_requests,
            verdict,
        });
    }
    Ok(repositories)
}

fn task_verdict(repositories: &[TaskRepositoryTrace]) -> Verdict {
    if repositories.iter().any(|r| r.verdict == Verdict::Red) {
        Verdict::Red
    } else if repositories.iter().any(|r| r.accepted_task.is_some()) && repositories.iter().filter(|r| r.accepted_task.is_some()).all(|r| r.verdict == Verdict::Green) {
        Verdict::Green
    } else {
        Verdict::None
    }
}

async fn task_runs(state: &AppState, task_id: Uuid) -> Result<Vec<RunView>, Error> {
    type Row = (Uuid, String, String, Option<String>, Option<String>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>);
    let rows: Vec<Row> = sqlx::query_as("SELECT id, status, harness, model_id, outcome, started_at, finished_at FROM agent_run WHERE agent_task_id = $1 ORDER BY created_at, id")
        .bind(task_id)
        .fetch_all(&state.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the runs of the task: {e}")))?;
    Ok(rows.into_iter().map(|(id, status, harness, model_id, outcome, started_at, finished_at)| RunView { id, status, harness, model_id, outcome, started_at, finished_at }).collect())
}

async fn merge_request_view(state: &AppState, repo_id: Uuid, task_id: Uuid, mr_id: Uuid) -> Result<MergeRequestView, Error> {
    let mr = state.merge_requests.get(mr_id).await?;
    let (head, head_source) = match resolve_branch_tip(state.git_backend.as_ref(), mr.source_repo_id, &mr.source_branch).await {
        Ok(tip) => (Some(tip.as_str().to_string()), Some("branch_tip")),
        Err(_) => {
            let recorded: Option<String> = sqlx::query_scalar(
                "SELECT commit_sha FROM agent_provenance WHERE repo_id = $1 AND agent_task_id = $2 AND resource_ref = $3 AND commit_sha IS NOT NULL ORDER BY created_at DESC LIMIT 1",
            )
            .bind(repo_id)
            .bind(task_id)
            .bind(&mr.source_branch)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the recorded commit of the merge request: {e}")))?
            .flatten();
            let source = recorded.as_ref().map(|_| "recorded");
            (recorded, source)
        }
    };
    let checks = match &head {
        Some(sha) => state.check_runs.list_check_runs(RepoId::new(repo_id), &common::Oid::new(sha.clone())?).await?,
        None => Vec::new(),
    };
    Ok(MergeRequestView {
        id: mr.id,
        title: mr.title,
        status: mr.status.as_str(),
        source_branch: mr.source_branch,
        head_sha: head,
        head_sha_source: head_source,
        verdict: verdict_of(&checks),
        checks: checks.into_iter().map(|c| CheckView { context: c.context, status: c.status.as_str(), conclusion: c.conclusion.map(|x| x.as_str()), target_url: c.target_url }).collect(),
    })
}

async fn requirement_trace(state: &AppState, system_id: OrgId, key: &str) -> Result<RequirementTrace, Error> {
    if key.is_empty() || key.len() > 128 {
        return Err(Error::InvalidInput("requirement must be a requirement id such as REQ-ABC-001".into()));
    }
    let members = state.system_repositories.list_for_system(system_id).await?;
    let spec_repo = members.iter().find(|m| m.role == SystemRepositoryRole::Spec).ok_or_else(|| Error::NotFound("the System has no SPEC repository".into()))?;
    let specs = state.spec.get_specs(spec_repo.repo_id).await?.ok_or_else(|| Error::NotFound("the SPEC repository has no projected OpenSpec tree".into()))?;
    let (capability_key, requirement) = specs
        .capabilities
        .iter()
        .find_map(|capability| capability.requirements.iter().find(|r| r.id.as_str() == key).map(|r| (capability.id.as_str().to_string(), r)))
        .ok_or_else(|| Error::NotFound(format!("requirement {key:?} in the current projection")))?;

    let mut changes = Vec::new();
    for summary in state.spec.get_changes(system_id.as_uuid()).await? {
        let Some(change) = state.spec.get_change(system_id.as_uuid(), &summary.slug).await? else { continue };
        let operations: Vec<String> = change.deltas.iter().filter(|d| d.requirement_key == key).map(|d| format!("{:?}", d.operation).to_uppercase()).collect();
        let tasks: Vec<TouchingTask> = change
            .tasks
            .iter()
            .filter(|t| t.fields.requirements.iter().any(|r| r == key))
            .map(|t| TouchingTask { number: t.number.clone(), done: t.done, description: t.fields.description.clone() })
            .collect();
        if operations.is_empty() && tasks.is_empty() {
            continue;
        }
        changes.push(TouchingChange { slug: change.slug, title: change.title, archived: change.archived_at.is_some(), operations, tasks });
    }
    Ok(RequirementTrace {
        kind: "requirement",
        requirement: RequirementView { id: key.to_string(), name: requirement.name.clone(), capability_key: capability_key.clone(), is_stable: requirement.id.is_stable() },
        source: SourceRef { repo_id: spec_repo.repo_id.as_uuid(), path: format!("openspec/specs/{capability_key}/spec.md"), commit: specs.source_sha.clone() },
        changes,
    })
}

#[cfg(test)]
mod verdict_tests {
    use super::*;

    fn check(status: CheckStatus, conclusion: Option<CheckConclusion>) -> CheckRun {
        let now = chrono::Utc::now();
        CheckRun { id: Uuid::new_v4(), repo_id: RepoId::generate(), sha: common::Oid::new("a".repeat(40)).expect("a 40-hex oid"), context: "ci".into(), status, conclusion, details: serde_json::json!({}), target_url: None, annotations: vec![], created_at: now, updated_at: now }
    }

    #[test]
    fn red_and_green_are_read_from_the_check_records() {
        use CheckConclusion::*;
        use CheckStatus::*;
        assert_eq!(verdict_of(&[]), Verdict::None, "no checks is neither green nor red");
        assert_eq!(verdict_of(&[check(Completed, Some(Success)), check(Completed, Some(Success))]), Verdict::Green);
        assert_eq!(verdict_of(&[check(Completed, Some(Success)), check(Completed, Some(Failure))]), Verdict::Red);
        assert_eq!(verdict_of(&[check(Completed, Some(TimedOut))]), Verdict::Red);
        assert_eq!(verdict_of(&[check(Completed, Some(Success)), check(InProgress, None)]), Verdict::None, "a check still running is not green");
        assert_eq!(verdict_of(&[check(Completed, Some(Success)), check(Completed, Some(Neutral))]), Verdict::None);
        assert_eq!(verdict_of(&[check(InProgress, None), check(Completed, Some(Failure))]), Verdict::Red, "one failure is enough");
    }
}
