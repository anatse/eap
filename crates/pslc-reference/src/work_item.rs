use crate::workflow::{start_instance, StartInstance, WorkflowError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DemoEvent {
    pub schema_version: String,
    pub event_class: String,
    pub occurred_at: String,
    pub environment: String,
    pub object_id: String,
    pub stand_id: String,
    pub show_id: String,
    pub build_id: String,
    pub mode: String,
    pub provenance: Value,
    pub source_refs: Value,
    pub origin_ref: String,
}

pub fn validate_demo_body(body: &Value) -> Result<Option<DemoEvent>, &'static str> {
    let Some(object) = body.as_object() else {
        return Ok(None);
    };
    if !object.contains_key("schema_version") {
        return Ok(None);
    }
    let event: DemoEvent = serde_json::from_value(body.clone()).map_err(|_| "invalid demo event schema")?;
    if event.schema_version != "pslc.event.v1" {
        return Err("unsupported demo event schema_version");
    }
    for field in [
        &event.event_class,
        &event.occurred_at,
        &event.environment,
        &event.object_id,
        &event.stand_id,
        &event.show_id,
        &event.build_id,
        &event.origin_ref,
    ] {
        if field.trim().is_empty() {
            return Err("demo event has an empty required field");
        }
    }
    if !matches!(event.mode.as_str(), "live" | "replay") {
        return Err("demo event mode must be live or replay");
    }
    if event.provenance.is_null() || event.source_refs.is_null() {
        return Err("demo event needs provenance and source_refs");
    }
    Ok(Some(event))
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkItemAttempt {
    pub id: Uuid,
    pub step: String,
    pub status: String,
    pub request_id: Uuid,
    pub execution_project_id: Uuid,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkItemCard {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub source_id: Uuid,
    pub source_name: String,
    pub external_event_id: String,
    pub schema_version: String,
    pub event_class: String,
    pub occurred_at: String,
    pub environment: String,
    pub object_id: String,
    pub stand_id: String,
    pub show_id: String,
    pub build_id: String,
    pub mode: String,
    pub provenance: Value,
    pub source_refs: Value,
    pub origin_ref: String,
    pub status: String,
    pub exclusion_reason: Option<String>,
    pub regulation_key: Option<String>,
    pub regulation_version: Option<i64>,
    pub workflow_instance_id: Option<Uuid>,
    pub initial_attempt_id: Option<Uuid>,
    pub attempts: Vec<WorkItemAttempt>,
}

#[derive(Debug)]
pub enum WorkItemError {
    InvalidEvent(&'static str),
    Database(sqlx::Error),
}

impl From<sqlx::Error> for WorkItemError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub async fn init_work_item_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_demo_stand (
            stand_id text PRIMARY KEY,
            environment text NOT NULL,
            object_id text NOT NULL,
            current_show_id text NOT NULL,
            build_id text NOT NULL,
            failing boolean NOT NULL DEFAULT true
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_demo_route (
            event_class text NOT NULL,
            environment text NOT NULL,
            regulation_key text NOT NULL,
            execution_project_id uuid NOT NULL,
            context_ttl_seconds bigint NOT NULL DEFAULT 3600,
            PRIMARY KEY (event_class, environment)
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_work_item (
            id uuid PRIMARY KEY REFERENCES pslc_intake_item(id) ON DELETE CASCADE,
            organization_id uuid NOT NULL,
            source_id uuid NOT NULL,
            source_name text NOT NULL,
            external_event_id text NOT NULL,
            schema_version text NOT NULL,
            event_class text NOT NULL,
            occurred_at text NOT NULL,
            environment text NOT NULL,
            object_id text NOT NULL,
            stand_id text NOT NULL,
            show_id text NOT NULL,
            build_id text NOT NULL,
            mode text NOT NULL CHECK (mode IN ('live', 'replay')),
            provenance jsonb NOT NULL,
            source_refs jsonb NOT NULL,
            origin_ref text NOT NULL,
            status text NOT NULL CHECK (status IN ('bound', 'excluded')),
            exclusion_reason text,
            regulation_key text,
            regulation_version bigint,
            workflow_instance_id uuid,
            initial_attempt_id uuid,
            created_at timestamptz NOT NULL DEFAULT now()
        )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_demo_stand(
    pool: &PgPool,
    stand_id: &str,
    environment: &str,
    object_id: &str,
    current_show_id: &str,
    build_id: &str,
    failing: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pslc_demo_stand (stand_id, environment, object_id, current_show_id, build_id, failing)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (stand_id) DO UPDATE
         SET environment = EXCLUDED.environment, object_id = EXCLUDED.object_id, current_show_id = EXCLUDED.current_show_id, build_id = EXCLUDED.build_id, failing = EXCLUDED.failing",
    )
    .bind(stand_id)
    .bind(environment)
    .bind(object_id)
    .bind(current_show_id)
    .bind(build_id)
    .bind(failing)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_demo_route(
    pool: &PgPool,
    event_class: &str,
    environment: &str,
    regulation_key: &str,
    execution_project_id: Uuid,
    context_ttl_seconds: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pslc_demo_route (event_class, environment, regulation_key, execution_project_id, context_ttl_seconds)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (event_class, environment) DO UPDATE
         SET regulation_key = EXCLUDED.regulation_key, execution_project_id = EXCLUDED.execution_project_id, context_ttl_seconds = EXCLUDED.context_ttl_seconds",
    )
    .bind(event_class)
    .bind(environment)
    .bind(regulation_key)
    .bind(execution_project_id)
    .bind(context_ttl_seconds)
    .execute(pool)
    .await?;
    Ok(())
}

fn row_to_card(row: &sqlx::postgres::PgRow, attempts: Vec<WorkItemAttempt>) -> Result<WorkItemCard, sqlx::Error> {
    Ok(WorkItemCard {
        id: row.try_get("id")?,
        organization_id: row.try_get("organization_id")?,
        source_id: row.try_get("source_id")?,
        source_name: row.try_get("source_name")?,
        external_event_id: row.try_get("external_event_id")?,
        schema_version: row.try_get("schema_version")?,
        event_class: row.try_get("event_class")?,
        occurred_at: row.try_get("occurred_at")?,
        environment: row.try_get("environment")?,
        object_id: row.try_get("object_id")?,
        stand_id: row.try_get("stand_id")?,
        show_id: row.try_get("show_id")?,
        build_id: row.try_get("build_id")?,
        mode: row.try_get("mode")?,
        provenance: row.try_get("provenance")?,
        source_refs: row.try_get("source_refs")?,
        origin_ref: row.try_get("origin_ref")?,
        status: row.try_get("status")?,
        exclusion_reason: row.try_get("exclusion_reason")?,
        regulation_key: row.try_get("regulation_key")?,
        regulation_version: row.try_get("regulation_version")?,
        workflow_instance_id: row.try_get("workflow_instance_id")?,
        initial_attempt_id: row.try_get("initial_attempt_id")?,
        attempts,
    })
}


async fn attempts_for(pool: &PgPool, instance_id: Option<Uuid>) -> Result<Vec<WorkItemAttempt>, sqlx::Error> {
    let Some(instance_id) = instance_id else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query(
        "SELECT id, step, status, request_id, execution_project_id
         FROM pslc_workflow_attempt WHERE instance_id = $1 ORDER BY created_at, id",
    )
    .bind(instance_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(WorkItemAttempt {
                id: row.try_get("id")?,
                step: row.try_get("step")?,
                status: row.try_get("status")?,
                request_id: row.try_get("request_id")?,
                execution_project_id: row.try_get("execution_project_id")?,
            })
        })
        .collect()
}

pub async fn get_work_item(pool: &PgPool, id: Uuid) -> Result<Option<WorkItemCard>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, organization_id, source_id, source_name, external_event_id, schema_version, event_class, occurred_at, environment, object_id, stand_id, show_id, build_id, mode, provenance, source_refs, origin_ref, status, exclusion_reason, regulation_key, regulation_version, workflow_instance_id, initial_attempt_id
         FROM pslc_work_item WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let instance_id: Option<Uuid> = row.try_get("workflow_instance_id")?;
    let attempts = attempts_for(pool, instance_id).await?;
    Ok(Some(row_to_card(&row, attempts)?))
}

pub async fn list_work_items(pool: &PgPool) -> Result<Vec<WorkItemCard>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, organization_id, source_id, source_name, external_event_id, schema_version, event_class, occurred_at, environment, object_id, stand_id, show_id, build_id, mode, provenance, source_refs, origin_ref, status, exclusion_reason, regulation_key, regulation_version, workflow_instance_id, initial_attempt_id
         FROM pslc_work_item ORDER BY created_at DESC, id",
    )
    .fetch_all(pool)
    .await?;
    let mut cards = Vec::with_capacity(rows.len());
    for row in rows {
        let instance_id: Option<Uuid> = row.try_get("workflow_instance_id")?;
        let attempts = attempts_for(pool, instance_id).await?;
        cards.push(row_to_card(&row, attempts)?);
    }
    Ok(cards)
}

pub async fn bind_intake_item(pool: &PgPool, intake_id: Uuid) -> Result<Option<WorkItemCard>, WorkItemError> {
    let mut lock_conn = pool.acquire().await.map_err(WorkItemError::Database)?;
    let lock_key = format!("pslc-work-item:{intake_id}");
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *lock_conn)
        .await
        .map_err(WorkItemError::Database)?;
    let result = bind_intake_item_locked(pool, intake_id).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *lock_conn)
        .await;
    result
}

async fn bind_intake_item_locked(pool: &PgPool, intake_id: Uuid) -> Result<Option<WorkItemCard>, WorkItemError> {
    if let Some(existing) = get_work_item(pool, intake_id).await? {
        return Ok(Some(existing));
    }
    let intake = sqlx::query(
        "SELECT i.organization_id, i.source_id, i.external_event_id, i.body, s.name AS source_name
         FROM pslc_intake_item i JOIN pslc_source s ON s.id = i.source_id WHERE i.id = $1",
    )
    .bind(intake_id)
    .fetch_optional(pool)
    .await?
    .ok_or(WorkItemError::InvalidEvent("intake item not found"))?;
    let body: Value = intake.try_get("body")?;
    let event = match validate_demo_body(&body) {
        Ok(Some(event)) => event,
        Ok(None) => return Ok(None),
        Err(reason) => return Err(WorkItemError::InvalidEvent(reason)),
    };
    let organization_id: Uuid = intake.try_get("organization_id")?;
    let source_id: Uuid = intake.try_get("source_id")?;
    let external_event_id: String = intake.try_get("external_event_id")?;
    let source_name: String = intake.try_get("source_name")?;

    let stand = sqlx::query(
        "SELECT environment, object_id, current_show_id, build_id, failing
         FROM pslc_demo_stand WHERE stand_id = $1",
    )
    .bind(&event.stand_id)
    .fetch_optional(pool)
    .await?;
    let mut exclusion: Option<&'static str> = None;
    let mut route: Option<(String, Uuid, i64)> = None;
    match stand {
        None => exclusion = Some("unknown_stand"),
        Some(stand) => {
            let stand_environment: String = stand.try_get("environment")?;
            let stand_object: String = stand.try_get("object_id")?;
            let current_show: String = stand.try_get("current_show_id")?;
            let stand_build: String = stand.try_get("build_id")?;
            let failing: bool = stand.try_get("failing")?;
            if stand_environment != event.environment {
                exclusion = Some("environment_mismatch");
            } else if stand_object != event.object_id {
                exclusion = Some("object_mismatch");
            } else if stand_build != event.build_id {
                exclusion = Some("build_mismatch");
            } else if !failing {
                exclusion = Some("build_already_healthy");
            } else if current_show != event.show_id {
                exclusion = Some("stale_show");
            } else {
                let row = sqlx::query(
                    "SELECT regulation_key, execution_project_id, context_ttl_seconds
                     FROM pslc_demo_route WHERE event_class = $1 AND environment = $2",
                )
                .bind(&event.event_class)
                .bind(&event.environment)
                .fetch_optional(pool)
                .await?;
                match row {
                    Some(row) => {
                        route = Some((
                            row.try_get("regulation_key")?,
                            row.try_get("execution_project_id")?,
                            row.try_get("context_ttl_seconds")?,
                        ));
                    }
                    None => exclusion = Some("no_runbook"),
                }
            }
        }
    }

    let status = if exclusion.is_some() { "excluded" } else { "bound" };
    let inserted = sqlx::query(
        "INSERT INTO pslc_work_item
            (id, organization_id, source_id, source_name, external_event_id, schema_version, event_class, occurred_at, environment, object_id, stand_id, show_id, build_id, mode, provenance, source_refs, origin_ref, status, exclusion_reason)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)
         ON CONFLICT (id) DO NOTHING RETURNING id",
    )
    .bind(intake_id)
    .bind(organization_id)
    .bind(source_id)
    .bind(&source_name)
    .bind(&external_event_id)
    .bind(&event.schema_version)
    .bind(&event.event_class)
    .bind(&event.occurred_at)
    .bind(&event.environment)
    .bind(&event.object_id)
    .bind(&event.stand_id)
    .bind(&event.show_id)
    .bind(&event.build_id)
    .bind(&event.mode)
    .bind(&event.provenance)
    .bind(&event.source_refs)
    .bind(&event.origin_ref)
    .bind(status)
    .bind(exclusion)
    .fetch_optional(pool)
    .await?;
    if inserted.is_none() {
        return Ok(get_work_item(pool, intake_id).await?);
    }

    if let Some((regulation_key, execution_project_id, context_ttl_seconds)) = route {
        let started = start_instance(
            pool,
            StartInstance {
                request_id: intake_id,
                regulation_key: regulation_key.clone(),
                execution_project_id,
                context_ttl_seconds,
            },
        )
        .await;
        match started {
            Ok(started) => {
                sqlx::query(
                    "UPDATE pslc_work_item
                     SET regulation_key = $2, regulation_version = $3, workflow_instance_id = $4, initial_attempt_id = $5
                     WHERE id = $1",
                )
                .bind(intake_id)
                .bind(&regulation_key)
                .bind(started.instance.regulation_version)
                .bind(started.instance.id)
                .bind(started.attempt_id)
                .execute(pool)
                .await?;
            }
            Err(WorkflowError::Blocked(reason)) => {
                sqlx::query("UPDATE pslc_work_item SET status = 'excluded', exclusion_reason = $2 WHERE id = $1")
                    .bind(intake_id)
                    .bind(reason)
                    .execute(pool)
                    .await?;
            }
            Err(WorkflowError::NotFound) => {
                sqlx::query("UPDATE pslc_work_item SET status = 'excluded', exclusion_reason = 'unknown_regulation' WHERE id = $1")
                    .bind(intake_id)
                    .execute(pool)
                    .await?;
            }
            Err(WorkflowError::Corrupt) => {
                sqlx::query("UPDATE pslc_work_item SET status = 'excluded', exclusion_reason = 'invalid_regulation' WHERE id = $1")
                    .bind(intake_id)
                    .execute(pool)
                    .await?;
            }
            Err(WorkflowError::StaleStep) => {
                sqlx::query("UPDATE pslc_work_item SET status = 'excluded', exclusion_reason = 'stale_step' WHERE id = $1")
                    .bind(intake_id)
                    .execute(pool)
                    .await?;
            }
            Err(WorkflowError::Database(error)) => return Err(WorkItemError::Database(error)),
        }
    }
    Ok(get_work_item(pool, intake_id).await?)
}

