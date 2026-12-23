use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkflowStep {
    pub name: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct NewRegulation {
    pub regulation_key: String,
    pub service: String,
    pub owner: String,
    pub environment: String,
    pub context_snapshot: String,
    pub success_criteria: Value,
    pub limits: Value,
    pub steps: Vec<WorkflowStep>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RegulationVersion {
    pub id: Uuid,
    pub regulation_key: String,
    pub version: i64,
    pub service: String,
    pub owner: String,
    pub environment: String,
    pub context_snapshot: String,
    pub success_criteria: Value,
    pub limits: Value,
    pub steps: Vec<WorkflowStep>,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkflowInstance {
    pub id: Uuid,
    pub request_id: Uuid,
    pub regulation_key: String,
    pub regulation_version_id: Uuid,
    pub regulation_version: i64,
    pub service: String,
    pub owner: String,
    pub environment: String,
    pub context_snapshot: String,
    pub success_criteria: Value,
    pub limits: Value,
    pub steps: Vec<WorkflowStep>,
    pub execution_project_id: Uuid,
    pub current_step: String,
    pub state: String,
    pub blocked_reason: Option<String>,
    pub revision: i64,
}

#[derive(Clone, Debug)]
pub struct StartInstance {
    pub request_id: Uuid,
    pub regulation_key: String,
    pub execution_project_id: Uuid,
    pub context_ttl_seconds: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Started {
    pub instance: WorkflowInstance,
    pub attempt_id: Uuid,
}

#[derive(Clone, Debug, Serialize)]
pub enum ResumeOutcome {
    Resumed { instance: WorkflowInstance, attempt_id: Uuid },
    Blocked { reason: &'static str, instance: WorkflowInstance },
}

#[derive(Debug)]
pub enum WorkflowError {
    Blocked(&'static str),
    StaleStep,
    NotFound,
    Corrupt,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for WorkflowError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub async fn init_workflow_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_regulation (
            id uuid PRIMARY KEY,
            regulation_key text NOT NULL,
            version bigint NOT NULL,
            service text NOT NULL,
            owner text NOT NULL,
            environment text NOT NULL,
            context_snapshot text NOT NULL,
            success_criteria jsonb NOT NULL,
            limits jsonb NOT NULL,
            steps jsonb NOT NULL,
            published_at timestamptz NOT NULL DEFAULT now(),
            UNIQUE (regulation_key, version)
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_workflow_instance (
            id uuid PRIMARY KEY,
            request_id uuid NOT NULL,
            regulation_key text NOT NULL,
            regulation_version_id uuid NOT NULL REFERENCES pslc_regulation(id),
            regulation_version bigint NOT NULL,
            service text NOT NULL,
            owner text NOT NULL,
            environment text NOT NULL,
            context_snapshot text NOT NULL,
            context_expires_at timestamptz NOT NULL,
            success_criteria jsonb NOT NULL,
            limits jsonb NOT NULL,
            steps jsonb NOT NULL,
            execution_project_id uuid NOT NULL,
            current_step text NOT NULL,
            state text NOT NULL DEFAULT 'running',
            blocked_reason text,
            revision bigint NOT NULL DEFAULT 1,
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now()
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_workflow_attempt (
            id uuid PRIMARY KEY,
            instance_id uuid NOT NULL REFERENCES pslc_workflow_instance(id),
            request_id uuid NOT NULL,
            execution_project_id uuid NOT NULL,
            step text NOT NULL,
            status text NOT NULL DEFAULT 'active',
            created_at timestamptz NOT NULL DEFAULT now()
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS pslc_environment_access (
            environment text PRIMARY KEY,
            allowed boolean NOT NULL,
            valid_until timestamptz NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_environment_access(
    pool: &PgPool,
    environment: &str,
    allowed: bool,
    valid_for_seconds: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO pslc_environment_access (environment, allowed, valid_until)
         VALUES ($1, $2, now() + make_interval(secs => $3::double precision))
         ON CONFLICT (environment) DO UPDATE
         SET allowed = EXCLUDED.allowed, valid_until = EXCLUDED.valid_until",
    )
    .bind(environment)
    .bind(allowed)
    .bind(valid_for_seconds as f64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn publish_regulation(
    pool: &PgPool,
    regulation: NewRegulation,
) -> Result<RegulationVersion, WorkflowError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("pslc-regulation:{}", regulation.regulation_key))
        .execute(&mut *tx)
        .await?;
    let version: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM pslc_regulation WHERE regulation_key = $1",
    )
    .bind(&regulation.regulation_key)
    .fetch_one(&mut *tx)
    .await?;
    let id = Uuid::new_v4();
    let steps = serde_json::to_value(&regulation.steps).map_err(|_| WorkflowError::Corrupt)?;
    sqlx::query(
        "INSERT INTO pslc_regulation (id, regulation_key, version, service, owner, environment, context_snapshot, success_criteria, limits, steps)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(id)
    .bind(&regulation.regulation_key)
    .bind(version)
    .bind(&regulation.service)
    .bind(&regulation.owner)
    .bind(&regulation.environment)
    .bind(&regulation.context_snapshot)
    .bind(&regulation.success_criteria)
    .bind(&regulation.limits)
    .bind(steps)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(RegulationVersion {
        id,
        regulation_key: regulation.regulation_key,
        version,
        service: regulation.service,
        owner: regulation.owner,
        environment: regulation.environment,
        context_snapshot: regulation.context_snapshot,
        success_criteria: regulation.success_criteria,
        limits: regulation.limits,
        steps: regulation.steps,
    })
}

fn validate_steps(steps: &[WorkflowStep]) -> Result<(), WorkflowError> {
    if steps.is_empty() {
        return Err(WorkflowError::Blocked("invalid_graph"));
    }
    let mut index = HashMap::new();
    for (position, step) in steps.iter().enumerate() {
        if step.name.trim().is_empty() || index.insert(step.name.as_str(), position).is_some() {
            return Err(WorkflowError::Blocked("invalid_graph"));
        }
    }
    for step in steps {
        for dependency in &step.depends_on {
            if !index.contains_key(dependency.as_str()) {
                return Err(WorkflowError::Blocked("invalid_graph"));
            }
        }
    }
    fn has_cycle(
        position: usize,
        steps: &[WorkflowStep],
        index: &HashMap<&str, usize>,
        state: &mut [u8],
    ) -> bool {
        match state[position] {
            1 => return true,
            2 => return false,
            _ => {}
        }
        state[position] = 1;
        for dependency in &steps[position].depends_on {
            if has_cycle(index[dependency.as_str()], steps, index, state) {
                return true;
            }
        }
        state[position] = 2;
        false
    }
    let mut state = vec![0u8; steps.len()];
    for position in 0..steps.len() {
        if has_cycle(position, steps, &index, &mut state) {
            return Err(WorkflowError::Blocked("dependency_cycle"));
        }
    }
    Ok(())
}

async fn access_allowed_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    environment: &str,
) -> Result<bool, sqlx::Error> {
    let allowed: Option<bool> = sqlx::query_scalar(
        "SELECT allowed AND valid_until > now() FROM pslc_environment_access WHERE environment = $1",
    )
    .bind(environment)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(allowed.unwrap_or(false))
}

fn row_to_instance(row: &sqlx::postgres::PgRow) -> Result<WorkflowInstance, WorkflowError> {
    let steps_value: Value = row.try_get("steps")?;
    let steps: Vec<WorkflowStep> =
        serde_json::from_value(steps_value).map_err(|_| WorkflowError::Corrupt)?;
    Ok(WorkflowInstance {
        id: row.try_get("id")?,
        request_id: row.try_get("request_id")?,
        regulation_key: row.try_get("regulation_key")?,
        regulation_version_id: row.try_get("regulation_version_id")?,
        regulation_version: row.try_get("regulation_version")?,
        service: row.try_get("service")?,
        owner: row.try_get("owner")?,
        environment: row.try_get("environment")?,
        context_snapshot: row.try_get("context_snapshot")?,
        success_criteria: row.try_get("success_criteria")?,
        limits: row.try_get("limits")?,
        steps,
        execution_project_id: row.try_get("execution_project_id")?,
        current_step: row.try_get("current_step")?,
        state: row.try_get("state")?,
        blocked_reason: row.try_get("blocked_reason")?,
        revision: row.try_get("revision")?,
    })
}

pub async fn get_instance(pool: &PgPool, id: Uuid) -> Result<WorkflowInstance, WorkflowError> {
    let row = sqlx::query(
        "SELECT id, request_id, regulation_key, regulation_version_id, regulation_version, service, owner, environment, context_snapshot, success_criteria, limits, steps, execution_project_id, current_step, state, blocked_reason, revision
         FROM pslc_workflow_instance WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or(WorkflowError::NotFound)?;
    row_to_instance(&row)
}

pub async fn start_instance(
    pool: &PgPool,
    start: StartInstance,
) -> Result<Started, WorkflowError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT id, version, service, owner, environment, context_snapshot, success_criteria, limits, steps
         FROM pslc_regulation WHERE regulation_key = $1 ORDER BY version DESC LIMIT 1 FOR UPDATE",
    )
    .bind(&start.regulation_key)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(WorkflowError::NotFound)?;
    let regulation_id: Uuid = row.try_get("id")?;
    let regulation_version: i64 = row.try_get("version")?;
    let service: String = row.try_get("service")?;
    let owner: String = row.try_get("owner")?;
    let environment: String = row.try_get("environment")?;
    let context_snapshot: String = row.try_get("context_snapshot")?;
    let success_criteria: Value = row.try_get("success_criteria")?;
    let limits: Value = row.try_get("limits")?;
    let steps_value: Value = row.try_get("steps")?;
    let steps: Vec<WorkflowStep> =
        serde_json::from_value(steps_value).map_err(|_| WorkflowError::Corrupt)?;

    if owner.trim().is_empty() {
        return Err(WorkflowError::Blocked("unknown_owner"));
    }
    validate_steps(&steps)?;
    if start.context_ttl_seconds <= 0 {
        return Err(WorkflowError::Blocked("context_expired"));
    }
    if !access_allowed_tx(&mut tx, &environment).await? {
        return Err(WorkflowError::Blocked("access_denied"));
    }

    attempt_limit(&limits)?;
    lock_attempt_budget(&mut tx, start.request_id).await?;
    let already_started: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pslc_workflow_instance WHERE request_id = $1)",
    )
    .bind(start.request_id)
    .fetch_one(&mut *tx)
    .await?;
    if already_started {
        return Err(WorkflowError::Blocked("request_already_started"));
    }

    let instance_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let first_step = steps[0].name.clone();
    let steps_json = serde_json::to_value(&steps).map_err(|_| WorkflowError::Corrupt)?;
    sqlx::query(
        "INSERT INTO pslc_workflow_instance
            (id, request_id, regulation_key, regulation_version_id, regulation_version, service, owner, environment, context_snapshot, context_expires_at, success_criteria, limits, steps, execution_project_id, current_step)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + make_interval(secs => $10::double precision), $11, $12, $13, $14, $15)",
    )
    .bind(instance_id)
    .bind(start.request_id)
    .bind(&start.regulation_key)
    .bind(regulation_id)
    .bind(regulation_version)
    .bind(&service)
    .bind(&owner)
    .bind(&environment)
    .bind(&context_snapshot)
    .bind(start.context_ttl_seconds as f64)
    .bind(&success_criteria)
    .bind(&limits)
    .bind(&steps_json)
    .bind(start.execution_project_id)
    .bind(&first_step)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO pslc_workflow_attempt (id, instance_id, request_id, execution_project_id, step)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(attempt_id)
    .bind(instance_id)
    .bind(start.request_id)
    .bind(start.execution_project_id)
    .bind(&first_step)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let instance = get_instance(pool, instance_id).await?;
    Ok(Started { instance, attempt_id })
}

fn attempt_limit(limits: &Value) -> Result<i64, WorkflowError> {
    match limits.get("attempts") {
        None => Ok(1),
        Some(limit) => limit
            .as_i64()
            .filter(|limit| *limit > 0)
            .ok_or(WorkflowError::Blocked("invalid_attempt_budget")),
    }
}

async fn lock_attempt_budget(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("pslc-attempt-budget:{request_id}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn resume_instance(
    pool: &PgPool,
    instance_id: Uuid,
) -> Result<ResumeOutcome, WorkflowError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT id, request_id, regulation_key, regulation_version_id, regulation_version, service, owner, environment, context_snapshot, success_criteria, limits, steps, execution_project_id, current_step, state, blocked_reason, revision
         FROM pslc_workflow_instance WHERE id = $1 FOR UPDATE",
    )
    .bind(instance_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(WorkflowError::NotFound)?;
    let environment: String = row.try_get("environment")?;
    let access_ok = access_allowed_tx(&mut tx, &environment).await?;
    let fresh: bool = sqlx::query_scalar(
        "SELECT context_expires_at > now() FROM pslc_workflow_instance WHERE id = $1",
    )
    .bind(instance_id)
    .fetch_one(&mut *tx)
    .await?;
    if !access_ok || !fresh {
        let reason = if !access_ok {
            "access_denied"
        } else {
            "context_expired"
        };
        sqlx::query(
            "UPDATE pslc_workflow_instance
             SET state = 'blocked', blocked_reason = $2, updated_at = now()
             WHERE id = $1",
        )
        .bind(instance_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let instance = get_instance(pool, instance_id).await?;
        return Ok(ResumeOutcome::Blocked { reason, instance });
    }
    let request_id: Uuid = row.try_get("request_id")?;
    let limits: Value = row.try_get("limits")?;
    let limit = attempt_limit(&limits)?;
    // Serialize budget reservations even when legacy data has multiple instances.
    lock_attempt_budget(&mut tx, request_id).await?;
    let attempts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pslc_workflow_attempt WHERE request_id = $1",
    )
    .bind(request_id)
    .fetch_one(&mut *tx)
    .await?;
    if attempts >= limit {
        tx.rollback().await?;
        return Ok(ResumeOutcome::Blocked {
            reason: "attempt_budget_exhausted",
            instance: get_instance(pool, instance_id).await?,
        });
    }
    let execution_project_id: Uuid = row.try_get("execution_project_id")?;
    let current_step: String = row.try_get("current_step")?;
    let attempt_id = Uuid::new_v4();
    sqlx::query(
        "UPDATE pslc_workflow_instance
         SET state = 'running', blocked_reason = NULL, revision = revision + 1, updated_at = now()
         WHERE id = $1",
    )
    .bind(instance_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO pslc_workflow_attempt (id, instance_id, request_id, execution_project_id, step, status)
         VALUES ($1, $2, $3, $4, $5, 'resumed')",
    )
    .bind(attempt_id)
    .bind(instance_id)
    .bind(request_id)
    .bind(execution_project_id)
    .bind(&current_step)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let instance = get_instance(pool, instance_id).await?;
    Ok(ResumeOutcome::Resumed {
        instance,
        attempt_id,
    })
}

pub async fn advance_step(
    pool: &PgPool,
    instance_id: Uuid,
    expected_step: &str,
    next_step: &str,
) -> Result<WorkflowInstance, WorkflowError> {
    let instance = get_instance(pool, instance_id).await?;
    if !instance.steps.iter().any(|step| step.name == next_step) {
        return Err(WorkflowError::Blocked("unknown_step"));
    }
    let updated = sqlx::query(
        "UPDATE pslc_workflow_instance
         SET current_step = $3, revision = revision + 1, updated_at = now()
         WHERE id = $1 AND current_step = $2 AND state = 'running'
         RETURNING id, request_id, regulation_key, regulation_version_id, regulation_version, service, owner, environment, context_snapshot, success_criteria, limits, steps, execution_project_id, current_step, state, blocked_reason, revision",
    )
    .bind(instance_id)
    .bind(expected_step)
    .bind(next_step)
    .fetch_optional(pool)
    .await?;
    match updated {
        Some(row) => row_to_instance(&row),
        None => Err(WorkflowError::StaleStep),
    }
}
