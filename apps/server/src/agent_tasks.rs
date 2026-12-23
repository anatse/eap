//! A flat, repo-scoped agent task queue (backlog item 9,
//! `tasks/impr_and_errors.md`'s own "Наброски" list): "Планирование
//! задач для агентов" -- scoped down (explicit decision, this session)
//! to a real queue multiple AI agents can pull work from without
//! colliding, not a dependency graph or automatic decomposition.
//!
//! **`Action` mirrors `merge_requests.rs`'s own established split**:
//! creating a new row needs only `Read` (the same standing
//! `create_merge_request` needs to open a draft -- nothing about adding
//! a queue entry touches git state), while every state-changing call on
//! an *existing* task (`update_fields`/claim/release/complete/cancel/
//! delete) needs `Write`, mirroring `update_merge_request`/
//! `close_merge_request`/`mark_ready`/`merge_merge_request`'s own
//! requirement.
//!
//! **`crates/agentgw`'s own `list_open_tasks`/`claim_task`/
//! `release_task`/`complete_task`/`create_task` MCP tools are the real
//! reason this queue exists** -- these REST routes are the human/UI-facing
//! mirror of the exact same `state.agent_tasks` trait object, useful for
//! a dashboard view or a CI script, but the queue's own core value (two
//! agents racing to claim the same task never both succeed) lives in
//! `AgentTaskRepository::claim`'s own atomic CAS, shared by both surfaces.

use crate::authn;
use crate::events;
use crate::outbox;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, RepoId};
use metadata::{AgentTask, AgentTaskPriority, AgentTaskStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "agent task API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

async fn get_owned(state: &AppState, repo_id: RepoId, task_id: Uuid) -> Result<AgentTask, Error> {
    let task = state.agent_tasks.get(task_id).await?;
    if task.repo_id != repo_id {
        return Err(Error::NotFound(format!("task {task_id} on repo {repo_id}")));
    }
    Ok(task)
}

/// task-webhooks (REQ-TWH-002/003): publishes `TaskStatusChanged` to the
/// outbox after a real transition has already committed -- best-effort,
/// same convention every other outbox publisher in this codebase follows
/// (the transition itself must not fail just because this write does).
pub(crate) async fn publish_task_status_changed(state: &AppState, task: &AgentTask, old_status: &str) {
    let openspec = match task.spec_change_task_id {
        Some(sct_id) => resolve_openspec_linkage(&state.db_pool, sct_id).await,
        None => None,
    };
    let event = events::TaskStatusChanged {
        task_id: task.id.to_string(),
        repo_id: task.repo_id.as_uuid().to_string(),
        title: task.title.clone(),
        old_status: old_status.to_string(),
        new_status: task.status.as_str().to_string(),
        claimed_by: task.claimed_by.clone(),
        skill_tags: task.skill_tags.clone(),
        occurred_at: task.updated_at.to_rfc3339(),
        openspec,
        coding_ready: task.spec_change_task_id.is_some() || task.merge_request_id.is_some(),
    };
    let payload = match serde_json::to_value(&event) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, task_id = %task.id, "failed to serialize task_status_changed event");
            return;
        }
    };
    let result = if old_status == "created" {
        publish_initial_task_status_once(state, task, &payload).await
    } else {
        outbox::record_event(&state.db_pool, task.repo_id.as_uuid(), events::TASK_STATUS_CHANGED_TOPIC, &task.id.to_string(), &payload).await
    };
    if let Err(e) = result {
        tracing::error!(error = %e, task_id = %task.id, "failed to record task_status_changed event in the outbox");
    }
}

/// The first `created -> open` notification is the durable dispatch trigger
/// for a newly materialized task. Reconciliation may rediscover the same task
/// after a crash, so serialize by task id and retain at most one initial row.
async fn publish_initial_task_status_once(state: &AppState, task: &AgentTask, payload: &serde_json::Value) -> sqlx::Result<()> {
    let mut tx = state.db_pool.begin().await?;
    let lock_key = format!("initial-task-dispatch:{}:{}", task.repo_id, task.id);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(lock_key)
        .execute(&mut *tx)
        .await?;
    let already_recorded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE repo_id = $1 AND topic = $2 AND event_key = $3 AND payload->>'old_status' = 'created' AND payload->>'new_status' = 'open')",
    )
    .bind(task.repo_id.as_uuid())
    .bind(events::TASK_STATUS_CHANGED_TOPIC)
    .bind(task.id.to_string())
    .fetch_one(&mut *tx)
    .await?;
    if !already_recorded {
        outbox::record_event(&mut *tx, task.repo_id.as_uuid(), events::TASK_STATUS_CHANGED_TOPIC, &task.id.to_string(), payload).await?;
    }
    tx.commit().await
}

/// Creates and announces the one active follow-up task for MR feedback.
/// The repository method owns the cross-REST/MCP deduplication race; this
/// module owns the task-status event needed by webhook workers.
pub async fn create_review_follow_up_task(state: &AppState, repo_id: RepoId, mr_id: Uuid, author_subject: &str) {
    match state.agent_tasks.create_review_follow_up(repo_id, mr_id, author_subject).await {
        Ok(Some(task)) => publish_task_status_changed(state, &task, "created").await,
        Ok(None) => {}
        Err(e) => tracing::error!(error = %e, %repo_id, %mr_id, "failed to create review follow-up task"),
    }
}

/// Resolves the same identifying info `RepoSpecPage.tsx` already shows
/// from the spec side (REQ-TWH-003) -- change slug plus the originating
/// requirement line's own section/number/text, not a bare id a receiver
/// would otherwise have to resolve itself.
async fn resolve_openspec_linkage(pool: &sqlx::PgPool, spec_change_task_id: Uuid) -> Option<events::TaskOpenSpecLinkage> {
    let row: Option<(String, Option<String>, Option<String>, String)> = sqlx::query_as(
        "SELECT sc.slug, sct.section, sct.number, sct.text \
         FROM spec_change_task sct JOIN spec_change sc ON sc.id = sct.spec_change_id \
         WHERE sct.id = $1",
    )
    .bind(spec_change_task_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    row.map(|(change_slug, section, number, text)| events::TaskOpenSpecLinkage { change_slug, section, number, text })
}

#[derive(Debug, Serialize)]
pub struct AgentTaskResponse {
    pub id: Uuid,
    pub revision: i64,
    pub attempt_generation: i64,
    pub repo_id: Uuid,
    pub title: String,
    pub description: String,
    pub status: &'static str,
    pub priority: &'static str,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub author_subject: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub spec_change_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    /// Backlog item 10 (tasks/improve_25-08.md): set when this task is a
    /// reviewer follow-up tied to one specific merge request, not just an
    /// ordinary queue entry.
    pub merge_request_id: Option<Uuid>,
    /// task 2.1: free-text labels a harness interprets on its own.
    /// `[]` when untagged, always present (not `Option`).
    pub skill_tags: Vec<String>,
    /// Immutable stage skillsets pinned to the task's product-process execution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_skillsets: Option<serde_json::Value>,
    /// Instructions pinned by the `product-process-profile:<slug>@<version>` task tag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_instructions: Option<String>,
    /// Why a `blocked` task waits: `dependencies`, `clarification` or
    /// `decomposition` (REQ-ACI-017). Absent for any other status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<&'static str>,
    /// task-webhooks (REQ-TWH-004): the same identifying information
    /// `RepoSpecPage.tsx` already shows from the spec side, resolved
    /// server-side so the task list itself can show it without a
    /// second round trip per task. `None` for a task that isn't
    /// adopted from an OpenSpec change (`spec_change_task_id` is also
    /// `None` then) -- populated by [`attach_openspec_linkage`], not by
    /// `From` below, since resolving it needs a database read `From`
    /// can't do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openspec: Option<TaskOpenSpecLinkage>,
    /// REQ-ACI-029: present only while the task's chain waits for its model provider's limit; absent -- not an empty or
    /// zero value -- for a task that does not wait. Populated by [`attach_model_limit_wait`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_limit_wait: Option<ModelLimitWaitResponse>,
    /// SDEL L1 (REQ-SDEL-004/005): task-specific hold. Historic/manual tasks are `released`.
    pub execution_release: &'static str,
    /// SDEL L1: the containing repository change's hold. Effective release requires both this and the task field released.
    pub change_execution_release: &'static str,
    pub execution_release_at: Option<DateTime<Utc>>,
    pub execution_release_by: Option<String>,
    pub execution_release_reason: Option<String>,
    /// REQ-STS-001: the task may start no earlier than this. Absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_not_before: Option<DateTime<Utc>>,
    /// REQ-STS-005: what an `open` task waits for -- `scheduled` (its start time) or `queued` (with the reason). Absent when
    /// the task waits for nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch_wait: Option<DispatchWaitResponse>,
    /// REQ-SEC-001: the scenarios this task proves and the check task of each, or why a binding is unresolved. Absent when
    /// adoption bound nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_binding: Option<serde_json::Value>,
}

#[derive(Debug, Serialize, Clone)]
pub struct DispatchWaitResponse {
    pub kind: &'static str,
    pub reason: String,
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, Clone)]
pub struct ModelLimitWaitResponse {
    /// Catalog slug of the deployment the chain waits on, when the catalog still has it.
    pub deployment: Option<String>,
    pub deployment_id: Option<Uuid>,
    pub limit_source: String,
    pub resumes_at: DateTime<Utc>,
    pub waited_seconds: i64,
    pub limit_seconds: i64,
}

impl From<metadata::model_limit_wait::ModelLimitWait> for ModelLimitWaitResponse {
    fn from(wait: metadata::model_limit_wait::ModelLimitWait) -> Self {
        Self { deployment: wait.deployment, deployment_id: wait.deployment_id, limit_source: wait.limit_source, resumes_at: wait.resumes_at, waited_seconds: wait.waited_seconds, limit_seconds: wait.limit_seconds }
    }
}

/// Adds `dispatch_wait` to the open tasks that wait for their time or their place in the queue (same rule: a failed read leaves
/// the tasks as they are).
async fn attach_dispatch_wait(pool: &sqlx::PgPool, mut responses: Vec<AgentTaskResponse>) -> Vec<AgentTaskResponse> {
    let ids: Vec<Uuid> = responses.iter().filter(|r| r.status == "open").map(|r| r.id).collect();
    match metadata::dispatch_wait::for_tasks(pool, &ids).await {
        Ok(mut waits) => {
            for r in &mut responses {
                r.dispatch_wait = waits.remove(&r.id).map(|wait| DispatchWaitResponse { kind: wait.kind, reason: wait.reason, until: wait.until });
            }
        }
        Err(e) => tracing::error!(error = %e, "failed to read dispatch waits for a task list"),
    }
    responses
}

/// Adds `model_limit_wait` to the tasks that wait. A failed read leaves the tasks as they are: the wait is information, not
/// something the listing may fail for.
async fn attach_model_limit_wait(pool: &sqlx::PgPool, mut responses: Vec<AgentTaskResponse>) -> Vec<AgentTaskResponse> {
    let ids: Vec<Uuid> = responses.iter().filter(|r| r.status == "in_progress").map(|r| r.id).collect();
    match metadata::model_limit_wait::for_tasks(pool, &ids).await {
        Ok(mut waits) => {
            for r in &mut responses {
                r.model_limit_wait = waits.remove(&r.id).map(Into::into);
            }
        }
        Err(e) => tracing::error!(error = %e, "failed to read model limit waits for a task list"),
    }
    responses
}

async fn attach_change_release(pool: &sqlx::PgPool, mut responses: Vec<AgentTaskResponse>) -> Result<Vec<AgentTaskResponse>, sqlx::Error> {
    let ids: Vec<Uuid> = responses.iter().filter_map(|response| response.repository_change_id).collect();
    if ids.is_empty() {
        return Ok(responses);
    }
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as("SELECT id, execution_release FROM repository_change WHERE id = ANY($1)")
        .bind(&ids)
        .fetch_all(pool)
        .await?;
    for response in &mut responses {
        if let Some(id) = response.repository_change_id
            && rows.iter().any(|(change_id, release)| *change_id == id && release.as_deref() == Some("held"))
        {
            response.change_execution_release = "held";
        }
    }
    Ok(responses)
}

async fn attach_process_skillsets(pool: &sqlx::PgPool, mut responses: Vec<AgentTaskResponse>) -> Result<Vec<AgentTaskResponse>, sqlx::Error> {
    let ids: Vec<Uuid> = responses.iter().map(|response| response.id).collect();
    if ids.is_empty() {
        return Ok(responses);
    }
    let rows: Vec<(Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT task.id,
                CASE WHEN phase.id IS NOT NULL THEN phase.resolved_skillsets ELSE execution.resolved_skillsets END
           FROM agent_task task
           JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
           LEFT JOIN product_process_phase_invocation phase ON phase.agent_task_id = task.id
          WHERE task.id = ANY($1)
            AND jsonb_array_length(CASE WHEN phase.id IS NOT NULL THEN phase.resolved_skillsets ELSE execution.resolved_skillsets END) > 0",
    ).bind(&ids).fetch_all(pool).await?;
    let by_id: std::collections::HashMap<Uuid, serde_json::Value> = rows.into_iter().collect();
    for response in &mut responses {
        response.resolved_skillsets = by_id.get(&response.id).cloned();
    }

    for response in &mut responses {
        let has_review_role = response.skill_tags.iter().any(|tag| matches!(tag.as_str(), "reviewer" | "supervisor"));
        let Some(pin) = response.skill_tags.iter().find_map(|tag| tag.strip_prefix("product-process-profile:")) else { continue };
        if !has_review_role { continue; }
        let Some((slug, version)) = pin.rsplit_once('@') else { continue };
        let Ok(version) = version.parse::<i32>() else { continue };
        if slug.is_empty() || version <= 0 { continue; }
        let profile: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT version.body FROM catalog_entity entity JOIN catalog_entity_version version ON version.entity_id = entity.id JOIN repository repo ON repo.org_id = entity.org_id WHERE repo.id = $1 AND entity.kind = 'profile' AND entity.slug = $2 AND version.version = $3",
        ).bind(response.repo_id).bind(slug).bind(version).fetch_optional(pool).await?;
        let profile = profile.ok_or(sqlx::Error::RowNotFound)?;
        response.review_instructions = profile.get("instructions").and_then(serde_json::Value::as_str).map(str::to_owned).filter(|value| !value.trim().is_empty());
        let pins = profile.get("review_skillsets").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
        if !pins.is_empty() {
            let mut resolved = response.resolved_skillsets.take().and_then(|value| value.as_array().cloned()).unwrap_or_default();
            for pin in pins {
                let Some(skillset) = pin.get("skillset").and_then(serde_json::Value::as_str) else { return Err(sqlx::Error::Protocol("invalid pinned review skillset".into())); };
                let Some(version) = pin.get("version").and_then(serde_json::Value::as_i64).and_then(|value| i32::try_from(value).ok()).filter(|value| *value > 0) else { return Err(sqlx::Error::Protocol("invalid pinned review skillset version".into())); };
                let content: Option<serde_json::Value> = sqlx::query_scalar(
                    "SELECT version.body FROM catalog_entity entity JOIN catalog_entity_version version ON version.entity_id = entity.id JOIN repository repo ON repo.org_id = entity.org_id WHERE repo.id = $1 AND entity.kind = 'skillset' AND entity.slug = $2 AND version.version = $3",
                ).bind(response.repo_id).bind(skillset).bind(version).fetch_optional(pool).await?;
                resolved.push(serde_json::json!({"skillset": skillset, "version": version, "content": content.ok_or(sqlx::Error::RowNotFound)?}));
            }
            response.resolved_skillsets = Some(serde_json::Value::Array(resolved));
        }
    }
    Ok(responses)
}

#[derive(Debug, Serialize, Clone)]
pub struct TaskOpenSpecLinkage {
    pub change_slug: String,
    pub section: Option<String>,
    pub number: Option<String>,
}

impl From<AgentTask> for AgentTaskResponse {
    fn from(t: AgentTask) -> Self {
        AgentTaskResponse {
            id: t.id,
            revision: t.revision,
            attempt_generation: t.attempt_generation,
            repo_id: t.repo_id.as_uuid(),
            title: t.title,
            description: t.description,
            status: t.status.as_str(),
            priority: t.priority.as_str(),
            claimed_by: t.claimed_by,
            claimed_at: t.claimed_at,
            completed_at: t.completed_at,
            author_subject: t.author_subject,
            created_at: t.created_at,
            updated_at: t.updated_at,
            spec_change_task_id: t.spec_change_task_id,
            repository_change_id: t.repository_change_id,
            merge_request_id: t.merge_request_id,
            skill_tags: t.skill_tags,
            blocked_reason: t.blocked_reason.map(|reason| reason.as_str()),
            openspec: None,
            resolved_skillsets: None,
            review_instructions: None,
            model_limit_wait: None,
            execution_release: if t.execution_release == "held" { "held" } else { "released" },
            change_execution_release: "released",
            execution_release_at: t.execution_release_at,
            execution_release_by: t.execution_release_by,
            execution_release_reason: t.execution_release_reason,
            start_not_before: t.start_not_before,
            dispatch_wait: None,
            evidence_binding: t.evidence_binding,
        }
    }
}

/// task-webhooks (REQ-TWH-004): resolves every response's own OpenSpec
/// linkage in one batched query (`= ANY($1)`), not one lookup per task --
/// the same "one extra query for the whole list" shape
/// `resolve_openspec_linkage`'s own webhook-payload counterpart
/// (`crates/agentgw/src/lib.rs`) uses for a single task, generalized to
/// a list. Best-effort: a lookup failure logs and leaves `openspec: None`
/// on every affected row rather than failing the whole list for a
/// display-only enrichment.
async fn attach_openspec_linkage(pool: &sqlx::PgPool, mut responses: Vec<AgentTaskResponse>) -> Vec<AgentTaskResponse> {
    let ids: Vec<Uuid> = responses.iter().filter_map(|r| r.spec_change_task_id).collect();
    if ids.is_empty() {
        return responses;
    }
    type OpenSpecLinkageRow = (Uuid, String, Option<String>, Option<String>);
    let rows: Result<Vec<OpenSpecLinkageRow>, sqlx::Error> = sqlx::query_as(
        "SELECT sct.id, sc.slug, sct.section, sct.number FROM spec_change_task sct JOIN spec_change sc ON sc.id = sct.spec_change_id WHERE sct.id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(error = %e, "failed to resolve OpenSpec linkage for a task list");
            return responses;
        }
    };
    let by_id: std::collections::HashMap<Uuid, TaskOpenSpecLinkage> =
        rows.into_iter().map(|(id, change_slug, section, number)| (id, TaskOpenSpecLinkage { change_slug, section, number })).collect();
    for r in &mut responses {
        if let Some(sct_id) = r.spec_change_task_id {
            r.openspec = by_id.get(&sct_id).cloned();
        }
    }
    responses
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
fn parse_priority(s: &str) -> Result<AgentTaskPriority, Response> {
    AgentTaskPriority::parse(s).map_err(|_| (StatusCode::BAD_REQUEST, format!("priority must be one of low/normal/high/urgent, got {s:?}")).into_response())
}

/// task 2.1: form only, never content -- proposal п.3 explicitly leaves
/// what a tag *means* uninterpreted by the platform (no skill registry,
/// no marketplace lookup, nothing to validate a name against). What's
/// checked here is only whether a value could plausibly be a label at
/// all: non-empty, no newline, a sane length cap, no exact duplicate.
const MAX_SKILL_TAGS: usize = 20;
// A Full Pin's `product-process-deployment:<uuid>@<version>` is 65 characters.
const MAX_SKILL_TAG_LEN: usize = 80;

#[allow(clippy::result_large_err)]
/// REQ-ECI-001/005: the execution-pin tags as a set, so an agent's ordinary
/// tag edit is allowed while adding, replacing or removing a pin is not.
fn execution_pin_tags(tags: &[String]) -> std::collections::BTreeSet<&str> {
    tags.iter()
        .map(String::as_str)
        .filter(|tag| {
            tag.starts_with("product-process-profile:")
                || tag.starts_with("product-process-deployment:")
        })
        .collect()
}

fn validate_skill_tags(tags: &[String]) -> Result<(), Box<Response>> {
    if tags.len() > MAX_SKILL_TAGS {
        return Err(Box::new((StatusCode::BAD_REQUEST, format!("skill_tags must not exceed {MAX_SKILL_TAGS} entries, got {}", tags.len())).into_response()));
    }
    let mut seen = std::collections::HashSet::with_capacity(tags.len());
    for tag in tags {
        if tag.trim().is_empty() {
            return Err(Box::new((StatusCode::BAD_REQUEST, "skill_tags must not contain an empty (or whitespace-only) entry").into_response()));
        }
        if tag.chars().count() > MAX_SKILL_TAG_LEN {
            return Err(Box::new((StatusCode::BAD_REQUEST, format!("skill tag {tag:?} exceeds {MAX_SKILL_TAG_LEN} characters")).into_response()));
        }
        if tag.contains('\n') || tag.contains('\r') {
            return Err(Box::new((StatusCode::BAD_REQUEST, format!("skill tag {tag:?} must not contain a newline")).into_response()));
        }
        if !seen.insert(tag.as_str()) {
            return Err(Box::new((StatusCode::BAD_REQUEST, format!("skill tag {tag:?} is duplicated")).into_response()));
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskRequest {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    /// Backlog item 10 (tasks/improve_25-08.md): ties this task to one
    /// merge request in this same repo -- a reviewer's concrete follow-up,
    /// not just a comment. `merge_requests::evaluate_merge_gate_for`
    /// refuses to merge that MR while this task (or any other tied to it)
    /// is still open.
    #[serde(default)]
    pub merge_request_id: Option<Uuid>,
    /// task 2.1: free-text labels a harness interprets on its own (load
    /// a same-named skill, if it has one). The platform validates only
    /// the form (`validate_skill_tags`), never the content.
    #[serde(default)]
    pub skill_tags: Vec<String>,
    /// REQ-STS-001: the task may start no earlier than this (RFC 3339, at most 30 days ahead).
    #[serde(default)]
    pub start_not_before: Option<DateTime<Utc>>,
}

/// For a PATCH field whose absence and `null` mean different things: `Some(None)` is "clear it", `None` is "leave it".
fn present_or_null<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn default_priority() -> String {
    "normal".to_string()
}

/// `POST /repos/{id}/tasks` -- `read`, mirroring
/// `create_merge_request`'s own "proposing something new needs only
/// read" standing (see this module's own doc).
pub async fn create_task(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<CreateTaskRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if req.title.is_empty() {
        return (StatusCode::BAD_REQUEST, "title must not be empty").into_response();
    }
    let priority = match parse_priority(&req.priority) {
        Ok(p) => p,
        Err(response) => return response,
    };
    if let Err(response) = validate_skill_tags(&req.skill_tags) {
        return *response;
    }
    // REQ-ECI-001/005 / ECI-R1: a pin is an owner-approved execution
    // requirement, not something an agent may add when creating its own task.
    if crate::agent_runs::token_kind(&state, &headers).await == "agent"
        && metadata::carries_execution_pin(&req.skill_tags)
    {
        return (StatusCode::FORBIDDEN, "an agent may not create a task with an execution pin; only a person, seed or adoption may set it").into_response();
    }
    if let Some(mr_id) = req.merge_request_id {
        // Same scoping check `merge_requests.rs::get_owned` uses -- a task
        // must not be linkable to an MR the caller only reached by guessing
        // a UUID from a different repo.
        match state.merge_requests.get(mr_id).await {
            Ok(mr) if mr.target_repo_id == repo_id => {}
            Ok(_) => return (StatusCode::BAD_REQUEST, "merge_request_id does not belong to this repository").into_response(),
            Err(e) => return error_response(e),
        }
    }

    match state.agent_tasks.create_with_start(Uuid::new_v4(), repo_id, &req.title, &req.description, priority, &claims.subject, req.merge_request_id, None, &req.skill_tags, req.start_not_before).await {
        Ok(task) => {
            publish_task_status_changed(&state, &task, "created").await;
            let mut waiting = attach_dispatch_wait(&state.db_pool, vec![AgentTaskResponse::from(task)]).await;
            (StatusCode::CREATED, Json(waiting.remove(0))).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct ListTasksQuery {
    pub status: Option<String>,
    /// Backlog item 10 (tasks/improve_25-08.md): narrow to the tasks
    /// linked to one merge request -- backs the MR detail page's own
    /// Tasks tab. Combines with `status` (both apply).
    pub merge_request_id: Option<Uuid>,
    /// Literal, case-insensitive search over title, description and claimant. The queue is searched in
    /// the database, so the browser never downloads a list it will not show.
    pub q: Option<String>,
    /// `all`, `without_explore`, `explore`, `propose`, `review`, `spec` or `other`.
    pub kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// `GET /repos/{id}/tasks` -- `read`. `?status=open` (or
/// `in_progress`/`done`/`cancelled`) narrows to one state; `?merge_request_id=`
/// narrows to one linked MR (both may be combined); either omitted lists
/// every task regardless of that dimension.
pub async fn list_tasks(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<ListTasksQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let status = match query.status.as_deref().map(AgentTaskStatus::parse) {
        Some(Ok(s)) => Some(s),
        Some(Err(_)) => return (StatusCode::BAD_REQUEST, "status must be one of open/in_progress/done/cancelled").into_response(),
        None => None,
    };
    if let Some(mr_id) = query.merge_request_id {
        let tasks = match state.agent_tasks.list_for_merge_request(mr_id).await {
            Ok(tasks) => tasks,
            Err(e) => return error_response(e),
        };
        // Defense in depth: `create_task` already refuses to link a task to
        // an MR outside this repo, so this filter should never trim
        // anything in practice -- but the route is repo-scoped and must
        // stay that way even if that invariant is ever violated.
        let tasks: Vec<_> = tasks.into_iter().filter(|t| t.repo_id == repo_id && status.is_none_or(|s| t.status == s)).collect();
        let responses = attach_openspec_linkage(&state.db_pool, tasks.into_iter().map(AgentTaskResponse::from).collect()).await;
        let responses = match attach_process_skillsets(&state.db_pool, responses).await {
            Ok(responses) => responses,
            Err(error) => return error_response(Error::Other(format!("failed to load pinned product-process skillsets: {error}"))),
        };
        let responses = attach_dispatch_wait(&state.db_pool, attach_model_limit_wait(&state.db_pool, responses).await).await;
        return Json(responses).into_response();
    }
    let kind = match query.kind.as_deref() {
        None | Some("all") | Some("") => None,
        Some(kind @ ("without_explore" | "explore" | "propose" | "review" | "spec" | "other")) => Some(kind.to_owned()),
        Some(other) => return (StatusCode::BAD_REQUEST, format!("kind must be all, without_explore, explore, propose, review, spec or other, got {other:?}")).into_response(),
    };
    let paged = kind.is_some() || query.q.as_deref().is_some_and(|q| !q.trim().is_empty()) || query.limit.is_some() || query.offset.is_some();
    if paged {
        let filters = metadata::AgentTaskPageFilters {
            status,
            query: query.q.clone(),
            kind,
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
        };
        let page = match state.agent_tasks.page_for_repo(repo_id, filters).await {
            Ok(page) => page,
            Err(e) => return error_response(e),
        };
        let total = page.total;
        let kind_counts = page.kind_counts;
        let responses = attach_openspec_linkage(&state.db_pool, page.tasks.into_iter().map(AgentTaskResponse::from).collect()).await;
        let responses = match attach_process_skillsets(&state.db_pool, responses).await {
            Ok(responses) => responses,
            Err(error) => return error_response(Error::Other(format!("failed to load pinned product-process skillsets: {error}"))),
        };
        let responses = attach_dispatch_wait(&state.db_pool, attach_model_limit_wait(&state.db_pool, responses).await).await;
        let mut response = Json(responses).into_response();
        if let Ok(value) = HeaderValue::from_str(&total.to_string()) {
            response.headers_mut().insert(HeaderName::from_static("x-total-count"), value);
        }
        let counts = serde_json::to_string(&kind_counts).unwrap_or_else(|_| "{}".to_owned());
        if let Ok(value) = HeaderValue::from_str(&counts) {
            response.headers_mut().insert(HeaderName::from_static("x-task-kind-counts"), value);
        }
        return response;
    }
    match state.agent_tasks.list_for_repo(repo_id, status).await {
        Ok(tasks) => {
            let responses = attach_openspec_linkage(&state.db_pool, tasks.into_iter().map(AgentTaskResponse::from).collect()).await;
            let responses = match attach_process_skillsets(&state.db_pool, responses).await {
                Ok(responses) => responses,
                Err(error) => return error_response(Error::Other(format!("failed to load pinned product-process skillsets: {error}"))),
            };
            let responses = attach_dispatch_wait(&state.db_pool, attach_model_limit_wait(&state.db_pool, responses).await).await;
            Json(responses).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn get_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match get_owned(&state, repo_id, task_id).await {
        Ok(task) => {
            let responses = attach_openspec_linkage(&state.db_pool, vec![AgentTaskResponse::from(task)]).await;
            let responses = match attach_process_skillsets(&state.db_pool, responses).await {
                Ok(responses) => responses,
                Err(error) => return error_response(Error::Other(format!("failed to load pinned product-process skillsets: {error}"))),
            };
            let responses = match attach_change_release(&state.db_pool, responses).await {
                Ok(responses) => responses,
                Err(error) => return error_response(Error::Other(format!("failed to load execution release: {error}"))),
            };
            let mut responses = attach_dispatch_wait(&state.db_pool, attach_model_limit_wait(&state.db_pool, responses).await).await;
            Json(responses.remove(0)).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct PatchTaskRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    /// task 2.1: `None` leaves existing tags untouched; `Some([])`
    /// explicitly clears them.
    #[serde(default)]
    pub skill_tags: Option<Vec<String>>,
    /// REQ-STS-002: `"2026-10-07T02:00:00Z"` sets the start time, `null` clears it (the task starts at once), absent leaves it.
    #[serde(default, deserialize_with = "present_or_null")]
    pub start_not_before: Option<Option<DateTime<Utc>>>,
}

/// `PATCH /repos/{id}/tasks/{task_id}` -- `write`, mirroring
/// `update_merge_request`'s own requirement (see this module's own doc).
pub async fn patch_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>, Json(req): Json<PatchTaskRequest>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    // REQ-ECI-001/005 / ECI-R1: an agent may edit ordinary tags, but not add,
    // replace or remove an owner-approved execution pin. Only a person, seed or
    // adoption may change the pin; this is the existing write authorization,
    // not a second system.
    if let Some(tags) = &req.skill_tags
        && crate::agent_runs::token_kind(&state, &headers).await == "agent"
        && execution_pin_tags(&existing.skill_tags) != execution_pin_tags(tags)
    {
        return (StatusCode::FORBIDDEN, "an agent may not add, replace or remove an execution pin; only a person, seed or adoption may change it").into_response();
    }
    let priority = match req.priority.as_deref().map(parse_priority) {
        Some(Ok(p)) => Some(p),
        Some(Err(response)) => return response,
        None => None,
    };
    if let Some(tags) = &req.skill_tags
        && let Err(response) = validate_skill_tags(tags)
    {
        return *response;
    }
    // The start time first: when it is refused (a run is under way, the date is too far) nothing else of the request is applied.
    if let Some(start) = req.start_not_before
        && let Err(e) = state.agent_tasks.set_start_not_before(task_id, start).await
    {
        return error_response(e);
    }
    match state.agent_tasks.update_fields(task_id, req.title.as_deref(), req.description.as_deref(), priority, req.skill_tags.as_deref()).await {
        Ok(task) => {
            let mut waiting = attach_dispatch_wait(&state.db_pool, vec![AgentTaskResponse::from(task)]).await;
            Json(waiting.remove(0)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `POST /repos/{id}/tasks/{task_id}/claim` -- `write`. Atomic CAS
/// (`AgentTaskRepository::claim`'s own doc); a losing racer gets a clean
/// 409, not a corrupted double-claim.
pub async fn claim_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    match state.agent_tasks.claim(task_id, &claims.subject).await {
        Ok(task) => {
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            let responses = match attach_process_skillsets(&state.db_pool, vec![AgentTaskResponse::from(task)]).await {
                Ok(responses) => responses,
                Err(error) => return error_response(Error::Other(format!("failed to load pinned product-process skillsets: {error}"))),
            };
            let mut responses = match attach_change_release(&state.db_pool, responses).await {
                Ok(responses) => responses,
                Err(error) => return error_response(Error::Other(format!("failed to load execution release: {error}"))),
            };
            Json(responses.remove(0)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `POST /repos/{id}/tasks/{task_id}/release` -- `write`. Only the
/// current claimant may release their own claim.
pub async fn release_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    match state.agent_tasks.release(task_id, &claims.subject).await {
        Ok(task) => {
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            Json(AgentTaskResponse::from(task)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// SDEL L1 (REQ-SDEL-005): one task's durable execution release. Deliberately separate from `release_task`, which frees a
/// claim: releasing execution never changes the task's claim and never creates or cancels a Run.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn release_task_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, task_id)): Path<(Uuid, Uuid)>,
    request: Option<Json<ExecutionReleaseRequest>>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a person may release execution").into_response();
    }
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    let reason = request.and_then(|Json(r)| r.reason).unwrap_or_else(|| "owner execution release".to_owned());
    match state.agent_tasks.release_execution(task_id, &claims.subject, &reason).await {
        Ok(task) => {
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            Json(AgentTaskResponse::from(task)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// SDEL L1 (REQ-SDEL-004): a task-specific execution hold that a change-level release must not clear.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn hold_task_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, task_id)): Path<(Uuid, Uuid)>,
    request: Option<Json<ExecutionReleaseRequest>>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a person may hold execution").into_response();
    }
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    let reason = request.and_then(|Json(r)| r.reason).unwrap_or_else(|| "owner execution hold".to_owned());
    match state.agent_tasks.hold_execution(task_id, &claims.subject, &reason).await {
        Ok(task) => {
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            Json(AgentTaskResponse::from(task)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// SDEL L1 (REQ-SDEL-005): release every held task of one repository change.
#[derive(Debug, Default, Deserialize)]
pub struct ExecutionReleaseRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn release_change_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, change_id)): Path<(Uuid, Uuid)>,
    request: Option<Json<ExecutionReleaseRequest>>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a person may release execution").into_response();
    }
    let reason = request.and_then(|Json(r)| r.reason).unwrap_or_else(|| "owner execution release".to_owned());
    match state.agent_tasks.release_execution_for_change(change_id, repo_id, &claims.subject, &reason).await {
        Ok(released_tasks) => Json(serde_json::json!({
            "repository_change_id": change_id,
            "released_tasks": released_tasks,
        })).into_response(),
        Err(e) => error_response(e),
    }
}

/// SDEL L4 (REQ-SDEL-004/005): re-hold a whole repository change, stronger than any task-level release. A task-specific
/// hold survives both directions; the change hold does not rewrite individual task rows. Person-only, like release.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn hold_change_execution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, change_id)): Path<(Uuid, Uuid)>,
    request: Option<Json<ExecutionReleaseRequest>>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a person may hold execution").into_response();
    }
    let reason = request.and_then(|Json(r)| r.reason).unwrap_or_else(|| "owner execution hold".to_owned());
    match state.agent_tasks.hold_execution_for_change(change_id, repo_id, &claims.subject, &reason).await {
        Ok(held_tasks) => Json(serde_json::json!({
            "repository_change_id": change_id,
            "held_tasks": held_tasks,
        })).into_response(),
        Err(e) => error_response(e),
    }
}

/// `POST /repos/{id}/tasks/{task_id}/complete` -- `write`. Same
/// claimant restriction as [`release_task`].
pub async fn complete_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    match state.agent_tasks.complete(task_id, &claims.subject).await {
        Ok(task) => {
            let advanced = state.spec.complete_product_process_phase_task(task_id).await;
            // The task is done either way, so its status change is announced before a refused transition is answered.
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            announce_unblocked_dependents(&state, task.id).await;
            match advanced {
                Ok(_) => Json(AgentTaskResponse::from(task)).into_response(),
                // evidence-gated-transitions 2.1: a transition waiting for unmet `requires` is answered, not only logged, as over MCP.
                Err(error) => {
                    tracing::warn!(%error, %task_id, "completed product-process phase did not advance");
                    error_response(error)
                }
            }
        }
        Err(e) => {
            // A retry also reconciles the durable phase checkpoint if the
            // task completion committed before a prior phase-finalization error,
            // and decides again a transition that waited for its `requires`.
            if let Err(error) = state.spec.complete_product_process_phase_task(task_id).await {
                tracing::warn!(%error, %task_id, "failed to reconcile completed product-process phase");
                return error_response(error);
            }
            error_response(e)
        },
    }
}

/// task 1.2 (REQ-AEP-005): after `blocking` closes, whatever it was
/// holding up that has *no other* unfinished blocker moves `blocked ->
/// open` (`AgentTaskRepository::unblock_dependents`'s own atomic,
/// idempotent transition), and each such task is announced exactly
/// once here -- not once per blocker closed, only once per task that
/// actually opened. `old_status` is always `Blocked`: that is the only
/// state `unblock_dependents` ever transitions out of.
async fn announce_unblocked_dependents(state: &AppState, blocking: Uuid) {
    match state.agent_tasks.unblock_dependents(blocking).await {
        Ok(opened) => {
            for task in &opened {
                publish_task_status_changed(state, task, AgentTaskStatus::Blocked.as_str()).await;
            }
        }
        Err(e) => tracing::error!(error = %e, task_id = %blocking, "failed to unblock dependents of a completed task"),
    }
}

/// `POST /repos/{id}/tasks/{task_id}/cancel` -- `write`. No claimant
/// restriction -- an admin/human should be able to cancel any
/// non-terminal task regardless of who claimed it (`AgentTaskRepository::
/// cancel`'s own doc). Deliberately not exposed as an MCP tool: an
/// agent may claim/release/complete its own work, but abandoning someone
/// else's task is left a human/REST-only action.
pub async fn cancel_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    match state.agent_tasks.cancel(task_id).await {
        Ok(task) => {
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            Json(AgentTaskResponse::from(task)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `POST /repos/{id}/tasks/{task_id}/reopen` -- `write`, human credentials
/// only (REQ-ACI-017). The one way a task blocked for decomposition (or clarification) returns
/// to dispatch: a person decided it can be attempted again, typically after
/// rewriting its text. An agent token is refused -- a chain must not be able
/// to undo its own stop. Not exposed as an MCP tool for the same reason.
pub async fn reopen_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    if crate::agent_runs::token_kind(&state, &headers).await == "agent" {
        return (StatusCode::FORBIDDEN, "only a person may return a cancelled or finished task, or one stopped for decomposition or clarification, to the queue").into_response();
    }
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    // Both reasons a chain stops a task for a person (REQ-ACI-017, ACI28) return the same way: a person
    // decides it can be attempted again. A clarification has no conversation behind an adopted task, so
    // this is its only way back.
    let reopened = if matches!(existing.status, metadata::AgentTaskStatus::Cancelled | metadata::AgentTaskStatus::Done) {
        // reopen-cancelled-task (REQ-RCT-001): a cancelled task, or one closed by mistake (`done`), comes back by the same person's decision.
        state.agent_tasks.reopen_cancelled(task_id).await
    } else if existing.blocked_reason == Some(metadata::AgentTaskBlockedReason::Clarification) {
        state.agent_tasks.reopen_for_new_attempt(task_id).await
    } else {
        state.agent_tasks.reopen_after_decomposition(task_id).await
    };
    match reopened {
        Ok(task) => {
            publish_task_status_changed(&state, &task, existing.status.as_str()).await;
            Json(AgentTaskResponse::from(task)).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn delete_task(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    match state.agent_tasks.delete(task_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

/// task 1.3 (REQ-AEP-004). A dependency edge is cross-repository by
/// design (design.md, Развилка 3), unlike `create_task`'s
/// `merge_request_id` link above, which is deliberately same-repo only
/// -- so the blocking task's *own* repository gets its own, independent
/// `Action::Write` check, not just the one named in this URL. Any
/// failure along that path (`blocking_task_id` doesn't exist, or the
/// caller lacks `Write` on its repository) collapses to the same 404
/// `get_owned` already gives for a task the caller has no standing on:
/// this codebase's own rule that a resource a caller cannot act on must
/// not be distinguishable from one that doesn't exist.
#[allow(clippy::result_large_err)]
async fn authorize_cross_repo_task_write(state: &AppState, claims: &auth::Claims, task_id: Uuid) -> Result<RepoId, Response> {
    let task = match state.agent_tasks.get(task_id).await {
        Ok(t) => t,
        Err(_) => return Err(error_response(Error::NotFound(format!("agent task {task_id}")))),
    };
    match state.authorizer.enforce(claims, Resource::Repository(task.repo_id), Action::Write).await {
        Ok(_) => Ok(task.repo_id),
        Err(_) => Err(error_response(Error::NotFound(format!("agent task {task_id}")))),
    }
}

#[derive(Debug, Deserialize)]
pub struct AddDependencyRequest {
    pub blocking_task_id: Uuid,
}

/// `POST /repos/{id}/tasks/{task_id}/dependencies` -- `write` on both
/// this repo and `blocking_task_id`'s own. Declares that `task_id`
/// cannot be claimed until `blocking_task_id` is `done` (REQ-AEP-004).
pub async fn add_task_dependency(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, task_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<AddDependencyRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    if let Err(response) = authorize_cross_repo_task_write(&state, &claims, req.blocking_task_id).await {
        return response;
    }
    match state.agent_tasks.add_dependency(task_id, req.blocking_task_id, &claims.subject).await {
        Ok(task) => Json(AgentTaskResponse::from(task)).into_response(),
        Err(e) => error_response(e),
    }
}

/// `DELETE /repos/{id}/tasks/{task_id}/dependencies/{blocking_task_id}`
/// -- same cross-repository authorization shape as the `POST` above.
/// Design.md's own named escape hatch for a `cancelled` blocker
/// (Развилка 11): if this was the last unfinished blocker,
/// `remove_dependency` unblocks `task_id` in the same call.
pub async fn remove_task_dependency(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id, blocking_task_id)): Path<(Uuid, Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let existing = match get_owned(&state, repo_id, task_id).await {
        Ok(task) => task,
        Err(e) => return error_response(e),
    };
    if let Err(response) = authorize_cross_repo_task_write(&state, &claims, blocking_task_id).await {
        return response;
    }
    match state.agent_tasks.remove_dependency(task_id, blocking_task_id).await {
        Ok(task) => {
            // Removing the edge may have been the last unfinished
            // blocker -- `remove_dependency` already performed that
            // transition atomically; this only announces it, same as
            // every other transition in this module.
            if existing.status == AgentTaskStatus::Blocked && task.status == AgentTaskStatus::Open {
                publish_task_status_changed(&state, &task, AgentTaskStatus::Blocked.as_str()).await;
            }
            Json(AgentTaskResponse::from(task)).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Serialize)]
pub struct DependencyTaskResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub title: String,
    pub status: &'static str,
}

/// Drops any task from `tasks` whose own repository the caller cannot
/// `Read` -- a blocker or dependent may live in a repository other than
/// the one this request was authorized against (REQ-AEP-004's
/// cross-repository edges). Filtered out silently, not shown redacted:
/// the same "invisible, not partially visible" rule
/// `authorize_cross_repo_task_write` applies to writes. A task already
/// in the authorized `repo_id` is kept without a second round trip.
async fn filter_readable(state: &AppState, claims: &auth::Claims, repo_id: RepoId, tasks: Vec<AgentTask>) -> Vec<DependencyTaskResponse> {
    let mut out = Vec::with_capacity(tasks.len());
    for t in tasks {
        let readable = t.repo_id == repo_id || state.authorizer.enforce(claims, Resource::Repository(t.repo_id), Action::Read).await.is_ok();
        if readable {
            out.push(DependencyTaskResponse { id: t.id, repo_id: t.repo_id.as_uuid(), title: t.title.clone(), status: t.status.as_str() });
        }
    }
    out
}

/// `GET /repos/{id}/tasks/{task_id}/blockers` -- `read`. What must
/// finish before `task_id` can start.
pub async fn list_task_blockers(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    match state.agent_tasks.list_blockers(task_id).await {
        Ok(blockers) => Json(filter_readable(&state, &claims, repo_id, blockers).await).into_response(),
        Err(e) => error_response(e),
    }
}

/// One attempt of a task's chain (`agent-coding-iteration` REQ-ACI-005, ACI6):
/// what it ran on, how it ended, and the platform's typed reason -- the class
/// the next attempt was taught from (REQ-ACI-011), not the model's own words.
#[derive(Debug, Serialize)]
pub struct AttemptResponse {
    pub id: Uuid,
    pub parent_run_id: Option<Uuid>,
    pub status: String,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    pub profile_id: Option<String>,
    pub profile_version: Option<i32>,
    pub model_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub failure: Option<AttemptFailureResponse>,
    /// What the next attempt is told about this one: the worker's own wording of
    /// the class and its evidence (`agent_controller_core::lesson`), not a copy.
    pub lesson: Option<String>,
    /// REQ-ACI-029: this attempt continues one whose model provider could not answer (`provider_unavailable`), after the wait --
    /// not a retry after a failure of its own work. `false` for the first attempt and for every other parent's class.
    pub after_model_limit_wait: bool,
    /// The milestones the worker recorded for this attempt, in the order it recorded them (task 5.1).
    pub events: Vec<AttemptEventResponse>,
}

#[derive(Debug, Serialize)]
pub struct AttemptEventResponse {
    pub seq: i32,
    pub event: String,
    pub data: serde_json::Value,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct AttemptFailureResponse {
    pub class: String,
    pub data: serde_json::Value,
}

#[derive(sqlx::FromRow)]
struct AttemptRow {
    id: Uuid,
    parent_run_id: Option<Uuid>,
    status: String,
    outcome: Option<String>,
    summary: Option<String>,
    profile_id: Option<String>,
    profile_version: Option<i32>,
    model_id: Option<String>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    failure_class: Option<String>,
    failure_data: Option<serde_json::Value>,
}

/// Every run of one task, as chains: each chain starts at a run whose parent is
/// not a run of this task and follows `parent_run_id` from there, so an attempt
/// sits after the attempt it continues even if the clock says otherwise. A task
/// reopened by a person gets a new chain beside the old one, not appended to it.
pub(crate) async fn task_attempt_chains(pool: &sqlx::PgPool, task_id: Uuid) -> sqlx::Result<Vec<Vec<AttemptResponse>>> {
    let rows: Vec<AttemptRow> = sqlx::query_as(
        "SELECT r.id, r.parent_run_id, r.status, r.outcome, r.summary, r.profile_id, r.profile_version, r.model_id,
                r.created_at, r.finished_at, f.class AS failure_class, f.data AS failure_data
           FROM agent_run r LEFT JOIN agent_run_failure f ON f.run_id = r.id
          WHERE r.agent_task_id = $1
          ORDER BY r.created_at, r.id",
    )
    .bind(task_id)
    .fetch_all(pool)
    .await?;
    let run_ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let event_rows: Vec<(Uuid, i32, String, serde_json::Value, DateTime<Utc>)> = sqlx::query_as(
        "SELECT run_id, seq, event, data, recorded_at FROM agent_run_event WHERE run_id = ANY($1) ORDER BY run_id, seq",
    )
    .bind(&run_ids)
    .fetch_all(pool)
    .await?;
    let mut events: std::collections::HashMap<Uuid, Vec<AttemptEventResponse>> = std::collections::HashMap::new();
    for (run_id, seq, event, data, recorded_at) in event_rows {
        events.entry(run_id).or_default().push(AttemptEventResponse { seq, event, data, recorded_at });
    }
    let failure_class_of: std::collections::HashMap<Uuid, String> = rows.iter().filter_map(|row| row.failure_class.clone().map(|class| (row.id, class))).collect();
    let attempts: Vec<AttemptResponse> = rows
        .into_iter()
        .map(|row| {
            let failure = row.failure_class.map(|class| AttemptFailureResponse { class, data: row.failure_data.unwrap_or(serde_json::Value::Null) });
            let lesson = failure.as_ref().and_then(|f| agent_controller_core::lesson::previous_attempt_block(&serde_json::json!({ "class": f.class, "data": f.data })));
            AttemptResponse {
            id: row.id,
            parent_run_id: row.parent_run_id,
            status: row.status,
            outcome: row.outcome,
            summary: row.summary,
            profile_id: row.profile_id,
            profile_version: row.profile_version,
            model_id: row.model_id,
            created_at: row.created_at,
            finished_at: row.finished_at,
            failure,
            lesson,
            after_model_limit_wait: row.parent_run_id.and_then(|parent| failure_class_of.get(&parent)).is_some_and(|class| class == "provider_unavailable"),
            events: events.remove(&row.id).unwrap_or_default(),
        }})
        .collect();
    Ok(chains_by_parent(attempts))
}

// Every graph index came from enumerating the same vector before conversion to slots.
#[allow(clippy::indexing_slicing)]
fn chains_by_parent(attempts: Vec<AttemptResponse>) -> Vec<Vec<AttemptResponse>> {
    let ids: std::collections::HashSet<Uuid> = attempts.iter().map(|a| a.id).collect();
    let mut children: std::collections::HashMap<Uuid, Vec<usize>> = std::collections::HashMap::new();
    let mut roots = Vec::new();
    for (index, attempt) in attempts.iter().enumerate() {
        match attempt.parent_run_id.filter(|parent| ids.contains(parent)) {
            Some(parent) => children.entry(parent).or_default().push(index),
            None => roots.push(index),
        }
    }
    let mut slots: Vec<Option<AttemptResponse>> = attempts.into_iter().map(Some).collect();
    let mut chains = Vec::new();
    for root in roots {
        let mut chain = Vec::new();
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            let Some(attempt) = slots[index].take() else { continue };
            // Children in creation order; a second child of one attempt (not expected
            // from the retry ledger) still shows, right after its sibling.
            if let Some(next) = children.get(&attempt.id) {
                stack.extend(next.iter().rev());
            }
            chain.push(attempt);
        }
        chains.push(chain);
    }
    chains
}

/// `GET /repos/{id}/tasks/{task_id}/attempts` -- `read`. The task's attempt
/// chains in `parent_run_id` order (REQ-ACI-005): one view of the whole chain
/// instead of unrelated run cards.
pub async fn list_task_attempts(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    match task_attempt_chains(&state.db_pool, task_id).await {
        Ok(chains) => Json(serde_json::json!({ "task_id": task_id, "chains": chains })).into_response(),
        Err(e) => error_response(Error::Other(e.to_string())),
    }
}

#[derive(Debug, serde::Deserialize)]
pub struct HistoryQuery {
    pub after_seq: Option<i32>,
    pub limit: Option<i64>,
}

/// `GET /repos/{id}/tasks/{task_id}/history?after_seq&limit` -- `read` (REQ-ATH-002). The history of the task, all its runs, a page at a time.
/// Run events carry only the state of the run's journal; the bodies are read through `GET .../agent-runs/{run}/journal`.
pub async fn get_task_history(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>, Query(query): Query<HistoryQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    match agentgw::task_history::read_page(&state.db_pool, state.agent_tasks.as_ref(), repo_id.as_uuid(), task_id, query.after_seq, query.limit).await {
        Ok(page) => Json(page).into_response(),
        Err(e) => error_response(e),
    }
}

/// `GET /repos/{id}/tasks/{task_id}/diagnostics` -- `read` (REQ-MAR-001, task 2.2): the task's whole
/// current diagnostic picture in one answer -- the chain's state with its honest last_error and
/// retry time, the latest diagnostic fact of every operation, and every run with a manual one
/// marked as one. The same projection answers the `get_task_diagnostics` MCP tool, so REST, MCP
/// and the UI cannot drift apart.
pub async fn get_task_diagnostics(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    match agentgw::task_history::read_task_diagnostics(&state.db_pool, state.agent_tasks.as_ref(), repo_id.as_uuid(), task_id).await {
        Ok(diagnostics) => Json(diagnostics).into_response(),
        Err(e) => error_response(e),
    }
}

/// `GET /repos/{id}/tasks/{task_id}/blocked` -- `read`. What `task_id`
/// is holding up -- the reverse direction, so a dependency is visible
/// from both ends (task 1.3's own DoD), not only from the task that
/// declared it.
pub async fn list_task_blocked(State(state): State<AppState>, headers: HeaderMap, Path((id, task_id)): Path<(Uuid, Uuid)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, task_id).await {
        return error_response(e);
    }
    match state.agent_tasks.list_blocked_by(task_id).await {
        Ok(blocked) => Json(filter_readable(&state, &claims, repo_id, blocked).await).into_response(),
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
// Tests deliberately index their asserted fixture shape.
#[allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::panic)]
mod attempt_chain_tests {
    use super::*;
    use metadata::{AgentRunRepository, AgentRunStatus, AgentRunUsageReport, AgentTaskRepository, NewAgentRun, PostgresAgentRunRepository, PostgresAgentTaskRepository};

    async fn run(runs: &PostgresAgentRunRepository, repo_id: RepoId, task_id: Uuid, parent: Option<Uuid>, class: Option<&str>) -> Uuid {
        let id = Uuid::new_v4();
        runs.create(NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task_id), repository_change_id: None,
            parent_run_id: parent, subject: "controller".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: Some("m".into()), profile_id: Some("p".into()), profile_version: Some(1),
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        if let Some(class) = class {
            runs.transition(id, "controller", AgentRunStatus::Failed, Some("attempt failed"), Some("failed"), &AgentRunUsageReport::default()).await.unwrap();
            runs.record_failure(id, "controller", class, &serde_json::json!({"n": 1})).await.unwrap();
        }
        id
    }

    /// REQ-ACI-005: the chain reads in `parent_run_id` order even when the clock
    /// disagrees, carries each attempt's class, and a later chain of the same task
    /// (after a person reopened it) stands beside the first one, not inside it.
    #[tokio::test]
    async fn a_tasks_attempts_read_as_chains_in_parent_order() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("attempts-{repo_id}")).bind(format!("/tmp/attempts-{repo_id}"))
            .execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(Uuid::new_v4(), repo_id, "chain", "", metadata::AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let other = tasks.create(Uuid::new_v4(), repo_id, "other", "", metadata::AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let runs = PostgresAgentRunRepository::new(pool.clone());
        let first = run(&runs, repo_id, task.id, None, Some("plan_invalid")).await;
        let second = run(&runs, repo_id, task.id, Some(first), Some("compile_error")).await;
        let third = run(&runs, repo_id, task.id, Some(second), None).await;
        let reopened = run(&runs, repo_id, task.id, None, Some("task_too_large")).await;
        run(&runs, repo_id, other.id, None, Some("no_edit")).await;
        // The clock says the third attempt came before the second one; the chain must not.
        sqlx::query("UPDATE agent_run SET created_at = created_at - interval '1 hour' WHERE id = $1").bind(third).execute(&pool).await.unwrap();

        let chains = task_attempt_chains(&pool, task.id).await.unwrap();
        let ids: Vec<Vec<Uuid>> = chains.iter().map(|chain| chain.iter().map(|a| a.id).collect()).collect();
        assert_eq!(ids, vec![vec![first, second, third], vec![reopened]]);
        let classes: Vec<Option<&str>> = chains[0].iter().map(|a| a.failure.as_ref().map(|f| f.class.as_str())).collect();
        assert_eq!(classes, vec![Some("plan_invalid"), Some("compile_error"), None]);
        assert_eq!(chains[0][1].failure.as_ref().unwrap().data, serde_json::json!({"n": 1}));
        assert_eq!(chains[1][0].failure.as_ref().unwrap().class, "task_too_large");
        // The lesson is the one the next attempt is given, worded from the class.
        let lesson = chains[0][0].lesson.as_deref().unwrap_or_default();
        assert!(lesson.starts_with("The previous attempt of this task failed (class plan_invalid)."), "{lesson}");
        assert!(chains[0][2].lesson.is_none(), "an attempt without a failure teaches nothing");
    }

    /// REQ-ACI-029 (task 4.3): the attempt that continues one stopped by its provider's limit is marked as a continuation after
    /// the wait, and an attempt after any other failure -- or the first one -- is not: a continuation must not read as a retry
    /// after the attempt's own failure, nor the other way round.
    #[tokio::test]
    async fn an_attempt_after_a_provider_limit_is_marked_as_a_continuation_and_no_other_is() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("after-wait-{repo_id}")).bind(format!("/tmp/after-wait-{repo_id}"))
            .execute(&pool).await.unwrap();
        let task = PostgresAgentTaskRepository::new(pool.clone()).create(Uuid::new_v4(), repo_id, "after wait", "", metadata::AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let runs = PostgresAgentRunRepository::new(pool.clone());
        let first = run(&runs, repo_id, task.id, None, Some("provider_unavailable")).await;
        let continuation = run(&runs, repo_id, task.id, Some(first), Some("test_failed")).await;
        let retry = run(&runs, repo_id, task.id, Some(continuation), None).await;

        let chains = task_attempt_chains(&pool, task.id).await.unwrap();

        let flags: Vec<(Uuid, bool)> = chains[0].iter().map(|attempt| (attempt.id, attempt.after_model_limit_wait)).collect();
        assert_eq!(flags, vec![(first, false), (continuation, true), (retry, false)], "only the child of a provider_unavailable attempt is a continuation after the wait");
    }
}
