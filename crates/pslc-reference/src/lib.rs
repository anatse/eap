use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

mod intake;
mod work_item;
mod workflow;

#[derive(Clone)]
struct App(PgPool);

#[derive(Deserialize, Serialize)]
pub struct Command {
    pub idempotency_key: String,
    pub expected_version: i64,
    pub value: String,
}

#[derive(Deserialize)]
pub struct NewObject {
    pub id: Uuid,
    pub value: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Receipt {
    pub key: String,
    pub object_id: Uuid,
    pub version: i64,
    pub value: String,
}

pub async fn router(pool: PgPool) -> Result<Router, sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS pslc_reference_objects (id uuid PRIMARY KEY, version bigint NOT NULL, value text NOT NULL)").execute(&pool).await?;
    sqlx::query("CREATE TABLE IF NOT EXISTS pslc_reference_receipts (key text PRIMARY KEY, body_hash bytea NOT NULL, receipt jsonb NOT NULL)").execute(&pool).await?;
    workflow::init_workflow_schema(&pool).await?;
    work_item::init_work_item_schema(&pool).await?;
    Ok(Router::new()
        .route("/objects", post(create))
        .route("/objects/{id}/commands", post(apply))
        .route("/operations/{key}", get(find))
        .with_state(App(pool.clone()))
        .merge(intake::router(pool).await?))
}

pub use intake::{IntakeRequest, intake_routes, register_source};
pub use work_item::{
    bind_intake_item, get_work_item, init_work_item_schema, list_work_items, set_demo_route,
    set_demo_stand, validate_demo_body, DemoEvent, WorkItemAttempt, WorkItemCard, WorkItemError,
};
pub use workflow::{
    advance_step, get_instance, init_workflow_schema, publish_regulation, resume_instance,
    set_environment_access, start_instance, NewRegulation, RegulationVersion, ResumeOutcome,
    StartInstance, Started, WorkflowError, WorkflowInstance, WorkflowStep,
};

async fn create(
    State(App(pool)): State<App>,
    Json(object): Json<NewObject>,
) -> (StatusCode, Json<serde_json::Value>) {
    match sqlx::query("INSERT INTO pslc_reference_objects (id, version, value) VALUES ($1, 1, $2) ON CONFLICT (id) DO NOTHING RETURNING id")
        .bind(object.id).bind(object.value).fetch_optional(&pool).await {
        Ok(Some(_)) => (StatusCode::CREATED, Json(serde_json::json!({"id":object.id,"version":1}))),
        Ok(None) => (StatusCode::CONFLICT, Json(serde_json::json!({"error":"object already exists"}))),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error":"database failure"}))),
    }
}

pub async fn create_object(pool: &PgPool, id: Uuid, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO pslc_reference_objects (id, version, value) VALUES ($1, 1, $2) ON CONFLICT (id) DO NOTHING")
        .bind(id).bind(value).execute(pool).await?;
    Ok(())
}

async fn apply(
    State(App(pool)): State<App>,
    Path(id): Path<Uuid>,
    Json(command): Json<Command>,
) -> (StatusCode, Json<serde_json::Value>) {
    match apply_tx(&pool, id, command).await {
        Ok(receipt) => (StatusCode::OK, Json(serde_json::to_value(receipt).unwrap())),
        Err(ApplyError::Conflict) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error":"idempotency key conflicts with another command"})),
        ),
        Err(ApplyError::Version) => (
            StatusCode::PRECONDITION_FAILED,
            Json(serde_json::json!({"error":"expected version is stale"})),
        ),
        Err(ApplyError::Database) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error":"database failure"})),
        ),
    }
}

async fn find(
    State(App(pool)): State<App>,
    Path(key): Path<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    match sqlx::query("SELECT receipt FROM pslc_reference_receipts WHERE key = $1")
        .bind(key)
        .fetch_optional(&pool)
        .await
    {
        Ok(Some(row)) => (StatusCode::OK, Json(row.get("receipt"))),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error":"operation not found"})),
        ),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error":"database failure"})),
        ),
    }
}

enum ApplyError {
    Conflict,
    Version,
    Database,
}

async fn apply_tx(pool: &PgPool, id: Uuid, command: Command) -> Result<Receipt, ApplyError> {
    if command.idempotency_key.trim().is_empty() {
        return Err(ApplyError::Conflict);
    }
    let body = serde_json::to_vec(&(id, command.expected_version, &command.value))
        .map_err(|_| ApplyError::Database)?;
    let hash = Sha256::digest(body);
    let mut tx = pool.begin().await.map_err(|_| ApplyError::Database)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&command.idempotency_key)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApplyError::Database)?;
    if let Some(row) =
        sqlx::query("SELECT body_hash, receipt FROM pslc_reference_receipts WHERE key = $1")
            .bind(&command.idempotency_key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| ApplyError::Database)?
    {
        if row.get::<Vec<u8>, _>("body_hash") != hash.as_slice() {
            return Err(ApplyError::Conflict);
        }
        return serde_json::from_value(row.get("receipt")).map_err(|_| ApplyError::Database);
    }
    let changed = sqlx::query("UPDATE pslc_reference_objects SET version = version + 1, value = $1 WHERE id = $2 AND version = $3 RETURNING version")
        .bind(&command.value).bind(id).bind(command.expected_version).fetch_optional(&mut *tx).await.map_err(|_| ApplyError::Database)?;
    let Some(row) = changed else {
        return Err(ApplyError::Version);
    };
    let receipt = Receipt {
        key: command.idempotency_key.clone(),
        object_id: id,
        version: row.get("version"),
        value: command.value,
    };
    sqlx::query(
        "INSERT INTO pslc_reference_receipts (key, body_hash, receipt) VALUES ($1, $2, $3)",
    )
    .bind(&receipt.key)
    .bind(hash.as_slice())
    .bind(serde_json::to_value(&receipt).map_err(|_| ApplyError::Database)?)
    .execute(&mut *tx)
    .await
    .map_err(|_| ApplyError::Database)?;
    tx.commit().await.map_err(|_| ApplyError::Database)?;
    Ok(receipt)
}
