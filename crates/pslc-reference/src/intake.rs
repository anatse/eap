use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Clone)]
struct IntakeApp(PgPool);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct IntakeRequest {
    pub external_event_id: String,
    pub body: Value,
}

pub async fn router(pool: PgPool) -> Result<Router, sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS pslc_source (id uuid PRIMARY KEY, organization_id uuid NOT NULL, name text NOT NULL, token_hash bytea NOT NULL, allowed_stand boolean NOT NULL DEFAULT false)")
        .execute(&pool).await?;
    sqlx::query("CREATE TABLE IF NOT EXISTS pslc_intake_item (id uuid PRIMARY KEY, organization_id uuid NOT NULL, source_id uuid NOT NULL REFERENCES pslc_source(id), external_event_id text NOT NULL, body_hash bytea NOT NULL, body jsonb NOT NULL, status text NOT NULL DEFAULT 'queued', created_at timestamptz NOT NULL DEFAULT now(), UNIQUE(organization_id, source_id, external_event_id))")
        .execute(&pool).await?;
    Ok(intake_routes(pool))
}

pub fn intake_routes<S>(pool: PgPool) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/sources/{source_id}/events", post(accept))
        .route("/sources/{source_id}/work-items/{id}", get(show))
        .with_state(IntakeApp(pool))
}

pub async fn register_source(
    pool: &PgPool,
    id: Uuid,
    organization_id: Uuid,
    name: &str,
    token: &str,
    allowed_stand: bool,
) -> Result<(), sqlx::Error> {
    let token_hash = Sha256::digest(token.as_bytes());
    sqlx::query("INSERT INTO pslc_source (id, organization_id, name, token_hash, allowed_stand) VALUES ($1, $2, $3, $4, $5)")
        .bind(id).bind(organization_id).bind(name).bind(token_hash.as_slice()).bind(allowed_stand).execute(pool).await?;
    Ok(())
}

async fn accept(
    State(IntakeApp(pool)): State<IntakeApp>,
    Path(source_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<IntakeRequest>,
) -> (StatusCode, Json<Value>) {
    let Some(token) = bearer(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "source credentials are required");
    };
    if request.external_event_id.trim().is_empty() || request.external_event_id.len() > 200 {
        return error(
            StatusCode::BAD_REQUEST,
            "external_event_id must contain 1 to 200 bytes",
        );
    }
    let source = match authenticated_source(&pool, source_id, token).await {
        Ok(Some(source)) => source,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "source credentials are invalid"),
        Err(()) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
    };
    if !source.get::<bool, _>("allowed_stand") {
        return error(StatusCode::FORBIDDEN, "source is not allowed on this stand");
    }

    if let Err(reason) = crate::work_item::validate_demo_body(&request.body) {
        return error(StatusCode::BAD_REQUEST, reason);
    }
    let body = match serde_json::to_vec(&request.body) {
        Ok(body) => body,
        Err(_) => return error(StatusCode::BAD_REQUEST, "body is not serializable"),
    };
    let mut versioned_body = b"pslc-intake-v1\0".to_vec();
    versioned_body.extend_from_slice(&body);
    let body_hash = Sha256::digest(versioned_body);
    let organization_id: Uuid = source.get("organization_id");
    let name: String = source.get("name");
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
    };
    let inserted = sqlx::query("INSERT INTO pslc_intake_item (id, organization_id, source_id, external_event_id, body_hash, body) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (organization_id, source_id, external_event_id) DO NOTHING RETURNING id")
        .bind(Uuid::new_v4()).bind(organization_id).bind(source_id).bind(request.external_event_id.trim()).bind(body_hash.as_slice()).bind(&request.body).fetch_optional(&mut *tx).await;
    let (id, status) = match inserted {
        Ok(Some(row)) => (row.get::<Uuid, _>("id"), StatusCode::CREATED),
        Ok(None) => {
            match sqlx::query("SELECT id, body_hash FROM pslc_intake_item WHERE organization_id=$1 AND source_id=$2 AND external_event_id=$3")
                .bind(organization_id).bind(source_id).bind(request.external_event_id.trim()).fetch_optional(&mut *tx).await {
                Ok(Some(row)) if constant_time_eq(row.get::<Vec<u8>, _>("body_hash").as_slice(), body_hash.as_slice()) => (row.get("id"), StatusCode::OK),
                Ok(Some(_)) => return error(StatusCode::CONFLICT, "external event id is already bound to another body"),
                Ok(None) => return error(StatusCode::INTERNAL_SERVER_ERROR, "intake row disappeared during conflict resolution"),
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
            }
        }
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
    };
    if tx.commit().await.is_err() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure");
    }
    if let Err(bind_error) = crate::work_item::bind_intake_item(&pool, id).await {
        match bind_error {
            crate::work_item::WorkItemError::InvalidEvent(reason) => return error(StatusCode::BAD_REQUEST, reason),
            crate::work_item::WorkItemError::Database(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
        }
    }
    (
        status,
        Json(
            serde_json::json!({"id":id,"source":name,"organization_id":organization_id,"status":"queued"}),
        ),
    )
}

async fn show(
    State(IntakeApp(pool)): State<IntakeApp>,
    Path((source_id, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let Some(token) = bearer(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "source credentials are required");
    };
    let source = match authenticated_source(&pool, source_id, token).await {
        Ok(Some(source)) => source,
        Ok(None) => return error(StatusCode::UNAUTHORIZED, "source credentials are invalid"),
        Err(()) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
    };
    if !source.get::<bool, _>("allowed_stand") {
        return error(StatusCode::FORBIDDEN, "source is not allowed on this stand");
    }
    let intake_row = match sqlx::query("SELECT id, status FROM pslc_intake_item WHERE id=$1 AND source_id=$2 AND organization_id=$3")
        .bind(id).bind(source_id).bind(source.get::<Uuid, _>("organization_id")).fetch_optional(&pool).await {
        Ok(Some(row)) => row,
        Ok(None) => return error(StatusCode::NOT_FOUND, "work item was not found"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "database failure"),
    };
    if let Ok(Some(card)) = crate::work_item::get_work_item(&pool, id).await {
        let mut value = serde_json::to_value(card).unwrap_or_else(|_| serde_json::json!({}));
        if let serde_json::Value::Object(map) = &mut value {
            map.insert("source".to_owned(), serde_json::json!(source.get::<String, _>("name")));
        }
        return (StatusCode::OK, Json(value));
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({"id":intake_row.get::<Uuid,_>("id"),"source":source.get::<String,_>("name"),"organization_id":source.get::<Uuid,_>("organization_id"),"status":intake_row.get::<String,_>("status")})),
    )
}

async fn authenticated_source(
    pool: &PgPool,
    source_id: Uuid,
    token: &str,
) -> Result<Option<sqlx::postgres::PgRow>, ()> {
    let row = sqlx::query(
        "SELECT organization_id, name, token_hash, allowed_stand FROM pslc_source WHERE id=$1",
    )
    .bind(source_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| ())?;
    Ok(row.filter(|row| {
        let expected: Vec<u8> = row.get("token_hash");
        constant_time_eq(
            expected.as_slice(),
            Sha256::digest(token.as_bytes()).as_slice(),
        )
    }))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

fn error(status: StatusCode, message: &str) -> (StatusCode, Json<Value>) {
    (status, Json(serde_json::json!({"error":message})))
}
