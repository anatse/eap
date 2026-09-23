//! Durable controller-side intent for one managed Kubernetes Job attempt.
//!
//! The controller is deliberately not allowed to use a pod-local ledger as
//! the source of truth. This table is the platform-side compare-and-set
//! boundary shared by every controller replica and survives a controller
//! restart. Kubernetes remains the source of truth for the Job itself; this
//! resource records the platform intent and the run identity needed to
//! reconcile the two without creating a second Agent Run.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, RepoId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "managed Job intent API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), Action::Write)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Deserialize)]
pub struct ReserveIntentRequest {
    pub dedup_key: String,
    pub task_id: Uuid,
    pub profile_id: String,
    pub profile_version: u32,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateIntentRequest {
    pub state: String,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ManagedJobIntentResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub task_id: Uuid,
    pub dedup_key: String,
    pub operation_key: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub attempt: i32,
    pub run_id: Option<Uuid>,
    pub state: String,
    pub last_error: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct IntentRow {
    id: Uuid,
    repo_id: Uuid,
    task_id: Uuid,
    dedup_key: String,
    operation_key: String,
    profile_id: String,
    profile_version: i32,
    attempt: i32,
    run_id: Option<Uuid>,
    state: String,
    last_error: Option<String>,
}

impl From<IntentRow> for ManagedJobIntentResponse {
    fn from(row: IntentRow) -> Self {
        Self {
            id: row.id,
            repo_id: row.repo_id,
            task_id: row.task_id,
            dedup_key: row.dedup_key,
            operation_key: row.operation_key,
            profile_id: row.profile_id,
            profile_version: row.profile_version as u32,
            attempt: row.attempt,
            run_id: row.run_id,
            state: row.state,
            last_error: row.last_error,
        }
    }
}

pub async fn reserve(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_uuid): Path<Uuid>,
    Json(request): Json<ReserveIntentRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if request.dedup_key.trim().is_empty()
        || request.profile_id.trim().is_empty()
        || request.profile_version == 0
    {
        return error_response(Error::InvalidInput(
            "dedup_key, profile_id and positive profile_version are required".into(),
        ));
    }
    let task_repo: Option<Uuid> = match sqlx::query_scalar(
        "SELECT repo_id FROM agent_task WHERE id = $1",
    )
    .bind(request.task_id)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(value) => value,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if task_repo != Some(repo_id.as_uuid()) {
        return error_response(Error::InvalidInput(
            "task_id does not belong to repository".into(),
        ));
    }

    let mut transaction = match state.db_pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    // Capacity is a reservation invariant, not an advisory hint in the
    // controller. Serialize reservations for the same profile so two
    // controller replicas cannot both observe the last free slot.
    if let Err(error) = sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("{}@{}", request.profile_id.trim(), request.profile_version))
        .execute(&mut *transaction)
        .await
    {
        return error_response(Error::Other(error.to_string()));
    }
    let dedup_exists: bool = match sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM managed_job_intent
              WHERE repo_id = $1 AND dedup_key = $2
         )",
    )
    .bind(repo_id.as_uuid())
    .bind(request.dedup_key.trim())
    .fetch_one(&mut *transaction)
    .await
    {
        Ok(value) => value,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if !dedup_exists {
        if let Some(max_concurrency) = request.max_concurrency {
            if max_concurrency == 0 {
                return error_response(Error::InvalidInput(
                    "max_concurrency must be positive".into(),
                ));
            }
            let active: i64 = match sqlx::query_scalar(
                "SELECT COUNT(*)
                   FROM managed_job_intent intent
              LEFT JOIN agent_run run ON run.id = intent.run_id
                  WHERE intent.profile_id = $1
                    AND intent.profile_version = $2
                    AND (
                         intent.state IN ('pending', 'run_created')
                         OR (
                             intent.state = 'job_created'
                             AND run.status IN ('created', 'running')
                         )
                    )",
            )
            .bind(request.profile_id.trim())
            .bind(request.profile_version as i32)
            .fetch_one(&mut *transaction)
            .await
            {
                Ok(value) => value,
                Err(error) => return error_response(Error::Other(error.to_string())),
            };
            if active >= i64::from(max_concurrency) {
                return error_response(Error::Conflict(format!(
                    "profile {}@{} is at capacity ({active}/{max_concurrency})",
                    request.profile_id.trim(),
                    request.profile_version
                )));
            }
        }
    }
    // Insert first so concurrent reservations do not both observe an empty
    // table and race into a unique-constraint error. `ON CONFLICT DO NOTHING`
    // waits for the competing transaction, then the loser reads the committed
    // row under the same transaction lock below.
    let inserted = match sqlx::query_as::<_, IntentRow>(
        "INSERT INTO managed_job_intent
            (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version)
         VALUES ($1, $2, $3, $3, $4, $5)
         ON CONFLICT (repo_id, dedup_key) DO NOTHING
         RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                   profile_version, attempt, run_id, state, last_error",
    )
    .bind(repo_id.as_uuid())
    .bind(request.task_id)
    .bind(request.dedup_key.trim())
    .bind(request.profile_id.trim())
    .bind(request.profile_version as i32)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(row) => row,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    let existing = match inserted {
        Some(row) => Some(row),
        None => match sqlx::query_as::<_, IntentRow>(
            "SELECT id, repo_id, task_id, dedup_key, operation_key, profile_id,
                    profile_version, attempt, run_id, state, last_error
               FROM managed_job_intent
              WHERE repo_id = $1 AND dedup_key = $2
              FOR UPDATE",
        )
        .bind(repo_id.as_uuid())
        .bind(request.dedup_key.trim())
        .fetch_optional(&mut *transaction)
        .await
        {
            Ok(row) => row,
            Err(error) => return error_response(Error::Other(error.to_string())),
        },
    };

    let row = if let Some(row) = existing {
        let task_status: String = match sqlx::query_scalar(
            "SELECT status FROM agent_task WHERE id = $1 AND repo_id = $2",
        )
        .bind(row.task_id)
        .bind(repo_id.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        {
            Ok(status) => status,
            Err(error) => return error_response(Error::Other(error.to_string())),
        };
        let run_status: Option<String> = match row.run_id {
            Some(run_id) => match sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&mut *transaction)
                .await
            {
                Ok(status) => status,
                Err(error) => return error_response(Error::Other(error.to_string())),
            },
            None => None,
        };
        let old_run_is_terminal = run_status.as_deref().is_some_and(|status| {
            matches!(status, "completed" | "failed" | "cancelled" | "timed_out")
        });
        if task_status == "open" && (old_run_is_terminal || row.state == "blocked") {
            let attempt = row.attempt.saturating_add(1);
            let operation_key = format!("{}:attempt-{attempt}", row.dedup_key);
            match sqlx::query_as::<_, IntentRow>(
                "UPDATE managed_job_intent
                    SET operation_key = $2, profile_id = $3, profile_version = $4,
                        attempt = $5, run_id = NULL, state = 'pending',
                        last_error = NULL, updated_at = now()
                  WHERE id = $1
              RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                        profile_version, attempt, run_id, state, last_error",
            )
            .bind(row.id)
            .bind(operation_key)
            .bind(request.profile_id.trim())
            .bind(request.profile_version as i32)
            .bind(attempt)
            .fetch_one(&mut *transaction)
            .await
            {
                Ok(row) => row,
                Err(error) => return error_response(Error::Other(error.to_string())),
            }
        } else {
            row
        }
    } else {
        unreachable!("managed Job intent insert must return the inserted row")
    };
    if let Err(error) = transaction.commit().await {
        return error_response(Error::Other(error.to_string()));
    }
    Json(ManagedJobIntentResponse::from(row)).into_response()
}

pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo_uuid, intent_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<UpdateIntentRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if !matches!(request.state.as_str(), "pending" | "run_created" | "job_created" | "blocked") {
        return error_response(Error::InvalidInput("invalid managed Job intent state".into()));
    }
    if let Some(run_id) = request.run_id {
        let run_repo: Option<Uuid> =
            match sqlx::query_scalar("SELECT repo_id FROM agent_run WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&state.db_pool)
                .await
            {
                Ok(repo) => repo,
                Err(error) => return error_response(Error::Other(error.to_string())),
            };
        if run_repo != Some(repo_id.as_uuid()) {
            return error_response(Error::InvalidInput("run_id does not belong to repository".into()));
        }
    }
    let row = match sqlx::query_as::<_, IntentRow>(
        "UPDATE managed_job_intent
            SET state = $3,
                run_id = COALESCE($4, run_id),
                last_error = $5,
                updated_at = now()
          WHERE id = $1 AND repo_id = $2
      RETURNING id, repo_id, task_id, dedup_key, operation_key, profile_id,
                profile_version, attempt, run_id, state, last_error",
    )
    .bind(intent_id)
    .bind(repo_id.as_uuid())
    .bind(request.state)
    .bind(request.run_id)
    .bind(request.last_error)
    .fetch_optional(&state.db_pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return error_response(Error::NotFound("managed Job intent not found".into())),
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    Json(ManagedJobIntentResponse::from(row)).into_response()
}

pub async fn list_due(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authn::authenticate(&state, &headers).await {
        return response;
    }
    match sqlx::query_as::<_, IntentRow>(
        "SELECT id, repo_id, task_id, dedup_key, operation_key, profile_id,
                profile_version, attempt, run_id, state, last_error
           FROM managed_job_intent
          WHERE state IN ('pending', 'run_created')
             OR (
                state = 'job_created'
                AND EXISTS (
                    SELECT 1
                      FROM agent_run
                     WHERE agent_run.id = managed_job_intent.run_id
                       AND agent_run.status IN ('created', 'running')
                )
             )
          ORDER BY updated_at, id
          LIMIT 100",
    )
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => Json(
            rows.into_iter()
                .map(ManagedJobIntentResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => error_response(Error::Other(error.to_string())),
    }
}
