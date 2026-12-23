//! The Postgres implementation of [`ModelLedger`]: the SQL of the ledger and of the circuit breaker of a deployment. It reads the `agent_run`
//! row of a request's run (to check that the run, its owner and its deployment belong together) and writes the pause the breaker holds in
//! `model_deployment_pause`. PSLC runs also enforce the shared budget pinned on the originating workflow.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

use crate::ledger::*;
use crate::ledger::output_cap_or_zero;

pub struct PostgresModelLedger {
    pool: PgPool,
}

impl PostgresModelLedger {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

async fn managed_deployment_is_bound_to_run(
    pool: &PgPool,
    run_id: Uuid,
    repo_id: RepoId,
    subject: &str,
    deployment_id: Uuid,
    origin: &str,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM agent_run r
             WHERE r.id = $1 AND r.repo_id = $2 AND r.subject = $3
               AND r.status IN ('created', 'running')
               AND (
                    (r.deployment_catalog_entity_id = $4 AND $5 NOT LIKE 'advisor-%')
                    OR (r.advisor_deployment_catalog_entity_id = $4 AND $5 LIKE 'advisor-%')
               )
        )",
    )
    .bind(run_id)
    .bind(repo_id.as_uuid())
    .bind(subject)
    .bind(deployment_id)
    .bind(origin)
    .fetch_one(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to validate managed model deployment binding: {error}")))
}
/// Pauses the deployment through the existing `model_deployment_pause` for `seconds`, never shortening a longer pause.
async fn pause_for_breaker(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid, run_id: Uuid, seconds: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO model_deployment_pause (deployment_catalog_entity_id, paused_until, limit_source, set_by_run_id)
         VALUES ($1, now() + ($2::bigint * interval '1 second'), 'circuit_breaker', $3)
         ON CONFLICT (deployment_catalog_entity_id) DO UPDATE SET
             paused_until = GREATEST(model_deployment_pause.paused_until, EXCLUDED.paused_until),
             limit_source = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN EXCLUDED.limit_source ELSE model_deployment_pause.limit_source END,
             set_by_run_id = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN EXCLUDED.set_by_run_id ELSE model_deployment_pause.set_by_run_id END,
             lifted_by = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN NULL ELSE model_deployment_pause.lifted_by END,
             lifted_at = CASE WHEN EXCLUDED.paused_until >= model_deployment_pause.paused_until THEN NULL ELSE model_deployment_pause.lifted_at END,
             updated_at = now()",
    ).bind(deployment_id).bind(seconds).bind(run_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    Ok(())
}

/// Ends a pause that the breaker itself holds; a longer pause of the provider's own reset time or of the budget stays.
async fn end_breaker_pause(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE model_deployment_pause SET paused_until = now(), updated_at = now() WHERE deployment_catalog_entity_id = $1 AND limit_source = 'circuit_breaker' AND paused_until > now()")
        .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    Ok(())
}

/// Opens the breaker (a new generation) for the cooldown and pauses the deployment for as long.
async fn open_breaker(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid, run_id: Uuid, cooldown_seconds: i64) -> Result<()> {
    sqlx::query(
        "UPDATE model_deployment_breaker SET state = 'open', consecutive_failures = 0, generation = generation + 1, opened_at = now(),
                cooldown_until = now() + ($2::bigint * interval '1 second'), probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
          WHERE deployment_catalog_entity_id = $1",
    ).bind(deployment_id).bind(cooldown_seconds).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    // The pause of a probe that just failed (up to its permit) must not outlast the cooldown that now applies.
    end_breaker_pause(tx, deployment_id).await?;
    pause_for_breaker(tx, deployment_id, run_id, cooldown_seconds).await
}

/// REQ-PLW-017: counts the outcome of one finalized model request in the shared breaker of its deployment. The thresholds are read
/// from the current version of the deployment, and a deployment without the setting has no breaker.
///
/// Closed: only a transient failure raises the series and only a success clears it; a permanent failure and an unknown outcome
/// change nothing. At the threshold the breaker opens and the deployment is paused through the existing `model_deployment_pause`
/// until the cooldown ends, without shortening a longer pause.
///
/// Half open: only the answer of the request that holds the probe permit counts. A success closes the breaker (a new generation, the
/// pause it held ends), a temporary failure opens it again for a full cooldown, and an answer that says nothing about the provider
/// (a permanent failure, an unknown outcome) gives the permit back.
///
/// A request admitted under an older generation, or while the breaker is open, is ignored: a late answer must not heal or
/// re-open a breaker that moved on.
async fn apply_breaker_outcome(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, deployment_id: Uuid, run_id: Uuid, request_key: &str, admitted_generation: i64, outcome: &str) -> Result<()> {
    let settings: Option<(i64, i64)> = sqlx::query_as(
        "SELECT (v.body->'provider_circuit_breaker'->>'failure_threshold')::bigint, (v.body->'provider_circuit_breaker'->>'cooldown_seconds')::bigint
           FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version
          WHERE e.id = $1 AND jsonb_typeof(v.body->'provider_circuit_breaker') = 'object'",
    ).bind(deployment_id).fetch_optional(&mut **tx).await.map_err(|error| Error::Other(format!("failed to read the circuit breaker setting: {error}")))?;
    let Some((threshold, cooldown_seconds)) = settings else { return Ok(()) };
    sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    let (state, failures, generation, probe_key): (String, i32, i64, Option<String>) = sqlx::query_as(
        "SELECT state, consecutive_failures, generation, probe_request_key FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1 FOR UPDATE",
    ).bind(deployment_id).fetch_one(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
    if generation != admitted_generation {
        return Ok(());
    }
    match (state.as_str(), outcome) {
        ("half_open", _) if probe_key.as_deref() == Some(request_key) => match outcome {
            "success" => {
                sqlx::query(
                    "UPDATE model_deployment_breaker SET state = 'closed', consecutive_failures = 0, generation = generation + 1, cooldown_until = NULL,
                            probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
                      WHERE deployment_catalog_entity_id = $1",
                ).bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
                end_breaker_pause(tx, deployment_id).await
            }
            "transient_failure" => open_breaker(tx, deployment_id, run_id, cooldown_seconds).await,
            _ => {
                sqlx::query("UPDATE model_deployment_breaker SET probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now() WHERE deployment_catalog_entity_id = $1")
                    .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
                end_breaker_pause(tx, deployment_id).await
            }
        },
        ("closed", "success") => {
            if failures > 0 {
                sqlx::query("UPDATE model_deployment_breaker SET consecutive_failures = 0, updated_at = now() WHERE deployment_catalog_entity_id = $1")
                    .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
            }
            Ok(())
        }
        ("closed", "transient_failure") if i64::from(failures) + 1 < threshold => {
            sqlx::query("UPDATE model_deployment_breaker SET consecutive_failures = consecutive_failures + 1, updated_at = now() WHERE deployment_catalog_entity_id = $1")
                .bind(deployment_id).execute(&mut **tx).await.map_err(|error| Error::Other(error.to_string()))?;
            Ok(())
        }
        ("closed", "transient_failure") => open_breaker(tx, deployment_id, run_id, cooldown_seconds).await,
        _ => Ok(()),
    }
}

#[async_trait]
impl ModelLedger for PostgresModelLedger {
    async fn usage_events_for_run(&self, run_id: Uuid) -> Result<Vec<DeploymentTokenUsageEvent>> {
        type UsageRow = (Uuid, Uuid, Uuid, Uuid, String, String, Option<i64>, Option<i64>, Option<serde_json::Value>, bool, String, i64, i64, Option<i64>, String, DateTime<Utc>);
        let rows: Vec<UsageRow> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at \
             FROM deployment_token_usage_event WHERE agent_run_id = $1 ORDER BY server_recorded_at ASC, id ASC",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read model usage receipts for Agent Run: {error}")))?;
        Ok(rows.into_iter().map(|row| DeploymentTokenUsageEvent {
            id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
            request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, provider_usage: row.8,
            is_unknown: row.9, request_state: row.10, reserved_tokens: row.11, estimated_input_tokens: row.12,
            server_recorded_at: row.15, request_outcome: row.14,
        }).collect())
    }

    async fn record_deployment_usage(&self, event: NewDeploymentTokenUsageEvent) -> Result<(DeploymentTokenUsageEvent, bool)> {
        if event.request_key.trim().is_empty() || event.request_key.len() > 200 {
            return Err(Error::InvalidInput("request_key must contain 1 to 200 bytes".into()));
        }
        if event.origin.trim().is_empty() || event.origin.len() > 80 {
            return Err(Error::InvalidInput("origin must contain 1 to 80 bytes".into()));
        }
        if !matches!(event.request_outcome.as_str(), "success" | "transient_failure" | "permanent_failure" | "unknown") {
            return Err(Error::InvalidInput("request_outcome is invalid".into()));
        }
        if event.input_tokens.is_some_and(|tokens| tokens < 0) || event.output_tokens.is_some_and(|tokens| tokens < 0) {
            return Err(Error::InvalidInput("token counts must not be negative".into()));
        }
        let owned = managed_deployment_is_bound_to_run(&self.pool, event.agent_run_id, event.repo_id, &event.subject, event.deployment_catalog_entity_id, &event.origin).await?;
        if !owned { return Err(Error::Forbidden("usage event does not match the owned run and deployment".into())); }

        let unknown = event.input_tokens.is_none() || event.output_tokens.is_none();
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        // The same per-deployment lock as admission: the series of the breaker is counted one outcome at a time.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(event.deployment_catalog_entity_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        type UsageRow = (Uuid, Uuid, Uuid, Uuid, String, String, Option<i64>, Option<i64>, Option<serde_json::Value>, bool, String, i64, i64, Option<i64>, String, DateTime<Utc>);
        let existing: Option<UsageRow> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at \
             FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2 FOR UPDATE",
        ).bind(event.deployment_catalog_entity_id).bind(&event.request_key).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read existing deployment usage: {error}")))?;
        let (row, created) = if let Some(row) = existing {
            if row.2 != event.repo_id.as_uuid() || row.3 != event.agent_run_id || row.5 != event.origin {
                return Err(Error::Conflict("request_key was already recorded for a different request".into()));
            }
            if row.10 == "reserved" {
                let updated: UsageRow = sqlx::query_as(
                    "UPDATE deployment_token_usage_event SET input_tokens = $2, output_tokens = $3, provider_usage = $4, is_unknown = $5, request_state = $6, request_outcome = $7, reserved_tokens = 0, server_recorded_at = clock_timestamp() \
                     WHERE id = $1 RETURNING id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at",
                ).bind(row.0).bind(event.input_tokens).bind(event.output_tokens).bind(&event.provider_usage).bind(unknown).bind(if unknown { "unknown" } else { "known" }).bind(&event.request_outcome)
                    .fetch_one(&mut *tx).await.map_err(|error| Error::Other(format!("failed to finalize model request usage: {error}")))?;
                // Only the first finalization of a request counts: a repeated receipt takes the branch below.
                let admitted_generation: i64 = sqlx::query_scalar("SELECT breaker_generation FROM deployment_token_usage_event WHERE id = $1")
                    .bind(updated.0).fetch_one(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
                apply_breaker_outcome(&mut tx, event.deployment_catalog_entity_id, event.agent_run_id, &event.request_key, admitted_generation, &event.request_outcome).await?;
                (updated, false)
            } else if row.6 == event.input_tokens && row.7 == event.output_tokens && row.8 == event.provider_usage && row.9 == unknown
                // A resolved record keeps the outcome its unknown result was counted under, so the repeat of the late receipt that resolved it
                // (a lost acknowledgement) says `success` over a record that does not.
                && (row.14 == event.request_outcome || (event.request_outcome == "success" && row.14 != "success"))
            {
                (row, false)
            } else if row.10 == "unknown" && !unknown
                && row.6.is_none_or(|input| Some(input) == event.input_tokens) && row.7.is_none_or(|output| Some(output) == event.output_tokens)
            {
                // R6: the complete receipt of a request that was left unknown resolves that same record. Its time, its outcome and the
                // breaker are not touched: the unknown result already counted once, in the window and in the series.
                let resolved: UsageRow = sqlx::query_as(
                    "UPDATE deployment_token_usage_event SET input_tokens = $2, output_tokens = $3, provider_usage = $4, is_unknown = FALSE, request_state = 'known' \
                     WHERE id = $1 RETURNING id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at",
                ).bind(row.0).bind(event.input_tokens).bind(event.output_tokens).bind(&event.provider_usage)
                    .fetch_one(&mut *tx).await.map_err(|error| Error::Other(format!("failed to resolve an unknown model request: {error}")))?;
                (resolved, false)
            } else {
                return Err(Error::Conflict("request_key was already recorded with a different payload".into()));
            }
        } else {
            return Err(Error::Forbidden("model receipt has no matching durable admission".into()));
        };
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok((DeploymentTokenUsageEvent {
            id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
            request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, provider_usage: row.8, is_unknown: row.9,
            request_state: row.10, request_outcome: row.14, reserved_tokens: row.11, estimated_input_tokens: row.12, server_recorded_at: row.15,
        }, created))
    }

    async fn breaker_gate(&self, deployment_id: Uuid, request_key: &str, run_id: Uuid) -> Result<BreakerGate> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(deployment_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        type GateRow = (String, Option<DateTime<Utc>>, Option<String>, Option<DateTime<Utc>>, bool, bool);
        let row: Option<GateRow> = sqlx::query_as(
            "SELECT breaker.state, breaker.cooldown_until, breaker.probe_request_key, breaker.probe_expires_at,
                    breaker.cooldown_until IS NOT NULL AND breaker.cooldown_until > now(),
                    breaker.probe_expires_at IS NOT NULL AND breaker.probe_expires_at > now()
               FROM model_deployment_breaker breaker
               JOIN catalog_entity entity ON entity.id = breaker.deployment_catalog_entity_id
               JOIN catalog_entity_version version ON version.entity_id = entity.id AND version.version = entity.current_version
              WHERE breaker.deployment_catalog_entity_id = $1 AND jsonb_typeof(version.body->'provider_circuit_breaker') = 'object'
              FOR UPDATE OF breaker",
        ).bind(deployment_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read the circuit breaker of a deployment: {error}")))?;
        let Some((state, cooldown_until, probe_key, probe_expires, cooling, permit_live)) = row else {
            tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
            return Ok(BreakerGate::Closed);
        };
        let gate = match state.as_str() {
            "open" if cooling => BreakerGate::Refused { retry_at: cooldown_until.unwrap_or_else(Utc::now) },
            "half_open" if permit_live => {
                if probe_key.as_deref() == Some(request_key) {
                    BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }
                } else {
                    BreakerGate::Refused { retry_at: probe_expires.unwrap_or_else(Utc::now) }
                }
            }
            "open" | "half_open" => {
                // The cooldown is over (or the permit of a probe that never answered ran out): this request is the probe.
                sqlx::query(
                    "UPDATE model_deployment_breaker SET state = 'half_open', probe_request_key = $2, probe_run_id = $3,
                            probe_expires_at = now() + ($4::bigint * interval '1 second'), updated_at = now()
                      WHERE deployment_catalog_entity_id = $1",
                ).bind(deployment_id).bind(request_key).bind(run_id).bind(PROBE_PERMIT_SECONDS as i64)
                    .execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
                // New Runs wait while the probe is in flight; the pause is the one the dispatcher already reads.
                pause_for_breaker(&mut tx, deployment_id, run_id, PROBE_PERMIT_SECONDS as i64).await?;
                BreakerGate::Probe { deadline_seconds: PROBE_PERMIT_SECONDS }
            }
            _ => BreakerGate::Closed,
        };
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(gate)
    }

    async fn release_breaker_probe(&self, deployment_id: Uuid, request_key: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(deployment_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        let released = sqlx::query(
            "UPDATE model_deployment_breaker SET probe_request_key = NULL, probe_expires_at = NULL, probe_run_id = NULL, updated_at = now()
              WHERE deployment_catalog_entity_id = $1 AND state = 'half_open' AND probe_request_key = $2",
        ).bind(deployment_id).bind(request_key).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        if released.rows_affected() > 0 {
            end_breaker_pause(&mut tx, deployment_id).await?;
        }
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))
    }

    async fn mark_unreported_model_requests_unknown(&self, run_id: Uuid) -> Result<()> {
        sqlx::query(
            "UPDATE deployment_token_usage_event SET request_state = 'unknown', request_outcome = 'unknown', is_unknown = TRUE, reserved_tokens = 0, server_recorded_at = clock_timestamp() \
             WHERE agent_run_id = $1 AND request_state = 'reserved'",
        )
        .bind(run_id)
        .execute(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to retain unresolved model request usage: {error}")))?;
        Ok(())
    }

    async fn admit_deployment_usage_request(
        &self,
        request: NewDeploymentTokenUsageAdmission,
        token_limit: Option<i64>,
        window_seconds: Option<i64>,
    ) -> Result<Option<(DeploymentTokenUsageEvent, bool)>> {
        if request.request_key.trim().is_empty() || request.request_key.len() > 200 || request.origin.trim().is_empty() || request.origin.len() > 80 {
            return Err(Error::InvalidInput("model request key or origin is invalid".into()));
        }
        // A response limit stands on its own (REQ-PLW-019); only a budget needs one, to know what a request can cost.
        if request.estimated_input_tokens < 0 || request.max_output_tokens.is_some_and(|tokens| tokens <= 0)
            || token_limit.is_some_and(|limit| limit <= 0) || window_seconds.is_some_and(|seconds| seconds <= 0)
            || token_limit.is_some() != window_seconds.is_some() || (token_limit.is_some() && request.max_output_tokens.is_none())
        {
            return Err(Error::InvalidInput("model request admission configuration is invalid".into()));
        }
        let owned = managed_deployment_is_bound_to_run(&self.pool, request.agent_run_id, request.repo_id, &request.subject, request.deployment_catalog_entity_id, &request.origin).await?;
        if !owned { return Err(Error::Forbidden("model request does not match the owned run and deployment".into())); }

        let reserved_tokens = request.estimated_input_tokens.saturating_add(output_cap_or_zero(request.max_output_tokens));
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(request.deployment_catalog_entity_id).execute(&mut *tx).await.map_err(|error| Error::Other(error.to_string()))?;
        type UsageRow = (Uuid, Uuid, Uuid, Uuid, String, String, Option<i64>, Option<i64>, Option<serde_json::Value>, bool, String, i64, i64, Option<i64>, String, DateTime<Utc>);
        let existing: Option<UsageRow> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at \
             FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2 FOR UPDATE",
        ).bind(request.deployment_catalog_entity_id).bind(&request.request_key).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read existing model request admission: {error}")))?;
        if let Some(row) = existing {
            if row.2 != request.repo_id.as_uuid() || row.3 != request.agent_run_id || row.5 != request.origin || row.12 != request.estimated_input_tokens {
                return Err(Error::Conflict("request_key was already admitted with a different payload".into()));
            }
            tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
            return Ok(Some((DeploymentTokenUsageEvent {
                id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
                request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, provider_usage: row.8, is_unknown: row.9,
                request_state: row.10, request_outcome: row.14, reserved_tokens: row.11, estimated_input_tokens: row.12, server_recorded_at: row.15,
            }, false)));
        }
        let pslc_budget: Option<(Uuid, Option<String>, bool)> = sqlx::query_as(
            "SELECT attempt.request_id, instance.limits->>'model_tokens',
                    instance.state = 'running' AND instance.context_expires_at > now()
                    AND EXISTS (SELECT 1 FROM pslc_environment_access access
                                 WHERE access.environment = instance.environment
                                   AND access.allowed AND access.valid_until > now())
               FROM pslc_workflow_attempt attempt
               JOIN pslc_workflow_instance instance ON instance.id = attempt.instance_id
              WHERE attempt.agent_run_id = $1",
        )
        .bind(request.agent_run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to read PSLC model budget: {error}")))?;
        let has_pslc_budget = pslc_budget.is_some();
        if let Some((request_id, limit, eligible)) = pslc_budget {
            if !eligible {
                return Err(Error::Forbidden("PSLC attempt context or environment access has expired".into()));
            }
            let limit = limit.and_then(|value| value.parse::<i64>().ok()).filter(|value| *value > 0)
                .ok_or_else(|| Error::InvalidInput("PSLC requires a positive model_tokens budget".into()))?;
            if request.max_output_tokens.is_none() {
                return Err(Error::InvalidInput("PSLC requires a model output token limit".into()));
            }
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(format!("pslc-attempt-budget:{request_id}"))
                .execute(&mut *tx)
                .await
                .map_err(|error| Error::Other(error.to_string()))?;
            let within_budget: bool = sqlx::query_scalar(
                "SELECT count(*) FILTER (WHERE usage.request_state = 'unknown') = 0
                   AND COALESCE(sum(CASE usage.request_state
                       WHEN 'known' THEN usage.input_tokens::numeric + usage.output_tokens
                       WHEN 'reserved' THEN usage.reserved_tokens END), 0) + $2::bigint <= $3::bigint
                 FROM pslc_workflow_attempt attempt
                 JOIN deployment_token_usage_event usage ON usage.agent_run_id = attempt.agent_run_id
                 WHERE attempt.request_id = $1",
            )
            .bind(request_id)
            .bind(reserved_tokens)
            .bind(limit)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| Error::Other(format!("failed to calculate PSLC model capacity: {error}")))?;
            if !within_budget {
                return Ok(None);
            }
        }
        if let (Some(limit), Some(window)) = (token_limit, window_seconds) {
            let lower = chrono::Utc::now() - chrono::Duration::seconds(window);
            let output_cap = output_cap_or_zero(request.max_output_tokens);
            let (used, unknown): (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(sum(tokens), 0)::bigint, COALESCE(sum(unknown_count), 0)::bigint FROM ( \
                 SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens WHEN request_state = 'reserved' THEN CASE WHEN reserved_tokens > 0 THEN reserved_tokens ELSE estimated_input_tokens + $3::bigint END ELSE 0 END), 0)::bigint AS tokens, count(*) FILTER (WHERE request_state = 'unknown')::bigint AS unknown_count \
                   FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                 UNION ALL SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens ELSE 0 END), 0)::bigint + COALESCE(sum(CASE WHEN request_state = 'reserved' THEN reserved_tokens ELSE 0 END), 0)::bigint, \
                   count(*) FILTER (WHERE request_state = 'unknown')::bigint FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                ) usage",
            ).bind(request.deployment_catalog_entity_id).bind(lower).bind(output_cap).fetch_one(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to calculate model request capacity: {error}")))?;
            if unknown > 0 || used.saturating_add(reserved_tokens) > limit {
                tx.rollback().await.map_err(|error| Error::Other(error.to_string()))?;
                return Ok(None);
            }
        }
        let reservation = if token_limit.is_some() || has_pslc_budget { reserved_tokens } else { 0 };
        let row: UsageRow = sqlx::query_as(
            "INSERT INTO deployment_token_usage_event (deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, deployment_version, breaker_generation) \
             VALUES ($1, $2, $3, $4, $5, TRUE, 'reserved', $6, $7, $8, \
                     (SELECT CASE WHEN $5 LIKE 'advisor-%' THEN advisor_deployment_version ELSE deployment_version END FROM agent_run WHERE id = $3), \
                     COALESCE((SELECT generation FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1), 0)) \
             RETURNING id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, max_output_tokens, request_outcome, server_recorded_at",
        ).bind(request.deployment_catalog_entity_id).bind(request.repo_id.as_uuid()).bind(request.agent_run_id)
            .bind(&request.request_key).bind(&request.origin).bind(reservation).bind(request.estimated_input_tokens)
            .bind(request.max_output_tokens).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to persist model request admission: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(Some((DeploymentTokenUsageEvent {
            id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2), agent_run_id: row.3,
            request_key: row.4, origin: row.5, input_tokens: row.6, output_tokens: row.7, provider_usage: row.8, is_unknown: row.9,
            request_state: row.10, request_outcome: row.14, reserved_tokens: row.11, estimated_input_tokens: row.12, server_recorded_at: row.15,
        }, true)))
    }

    async fn admit_diagnostic_usage_request(&self, request: NewDeploymentDiagnosticUsageReservation, token_limit: Option<i64>, window_seconds: Option<i64>) -> Result<bool> {
        if request.request_key.trim().is_empty() || request.request_key.len() > 200 || request.origin.trim().is_empty() || request.origin.len() > 80 {
            return Err(Error::InvalidInput("diagnostic request key or origin is invalid".into()));
        }
        if request.reserved_tokens < 0 || token_limit.is_some_and(|value| value <= 0) || window_seconds.is_some_and(|value| value <= 0) || token_limit.is_some() != window_seconds.is_some() {
            return Err(Error::InvalidInput("diagnostic budget configuration is invalid".into()));
        }
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(request.deployment_catalog_entity_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if let (Some(limit), Some(window)) = (token_limit, window_seconds) {
            let (now,): (DateTime<Utc>,) = sqlx::query_as("SELECT clock_timestamp()").fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            let lower = now - chrono::Duration::seconds(window);
            let (used, unknown): (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(sum(tokens), 0)::bigint, COALESCE(sum(unknown_count), 0)::bigint FROM ( \
                 SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens WHEN request_state = 'reserved' THEN CASE WHEN reserved_tokens > 0 THEN reserved_tokens ELSE estimated_input_tokens + COALESCE(max_output_tokens, 0) END ELSE 0 END), 0)::bigint AS tokens, count(*) FILTER (WHERE request_state = 'unknown')::bigint AS unknown_count \
                   FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                 UNION ALL SELECT COALESCE(sum(CASE WHEN request_state = 'known' THEN input_tokens + output_tokens ELSE 0 END), 0)::bigint + COALESCE(sum(CASE WHEN request_state = 'reserved' THEN reserved_tokens ELSE 0 END), 0)::bigint, \
                   count(*) FILTER (WHERE request_state = 'unknown')::bigint FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND (request_state = 'reserved' OR server_recorded_at > $2) \
                ) usage",
            ).bind(request.deployment_catalog_entity_id).bind(lower).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            if unknown > 0 || used.saturating_add(request.reserved_tokens) > limit {
                tx.rollback().await.map_err(|e| Error::Other(e.to_string()))?;
                return Ok(false);
            }
        }
        let inserted = sqlx::query("INSERT INTO deployment_diagnostic_usage_event (deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens) VALUES ($1, $2, $3, $4, 'reserved', $5) ON CONFLICT (deployment_catalog_entity_id, request_key) DO NOTHING")
            .bind(request.deployment_catalog_entity_id).bind(request.operation_id).bind(&request.request_key).bind(&request.origin).bind(request.reserved_tokens)
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if inserted.rows_affected() == 0 { return Err(Error::Conflict("diagnostic request key was already admitted".into())); }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(true)
    }

    async fn record_diagnostic_usage(&self, deployment_id: Uuid, request_key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<DeploymentDiagnosticUsageEvent> {
        if input_tokens.is_some_and(|value| value < 0) || output_tokens.is_some_and(|value| value < 0) { return Err(Error::InvalidInput("token counts must not be negative".into())); }
        type DiagnosticRow = (Uuid, Uuid, Uuid, String, String, String, i64, Option<i64>, Option<i64>, DateTime<Utc>, Option<DateTime<Utc>>);
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let row: Option<DiagnosticRow> = sqlx::query_as("SELECT id, deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, created_at, server_recorded_at FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2 FOR UPDATE")
            .bind(deployment_id).bind(request_key).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some(row) = row else { return Err(Error::NotFound("diagnostic request reservation not found".into())); };
        let complete = input_tokens.is_some() && output_tokens.is_some();
        let next_state = match row.5.as_str() {
            "reserved" => if complete { "known" } else { "unknown" },
            "unknown" if complete && row.7.is_none_or(|value| Some(value) == input_tokens) && row.8.is_none_or(|value| Some(value) == output_tokens) => "known",
            "unknown" if row.7 == input_tokens && row.8 == output_tokens => "unknown",
            "known" if row.7 == input_tokens && row.8 == output_tokens => "known",
            _ => return Err(Error::Conflict("diagnostic request was already reported with a different payload".into())),
        };
        let updated: DiagnosticRow = sqlx::query_as("UPDATE deployment_diagnostic_usage_event SET request_state = $2, input_tokens = $3, output_tokens = $4, server_recorded_at = COALESCE(server_recorded_at, clock_timestamp()) WHERE id = $1 RETURNING id, deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, created_at, server_recorded_at")
            .bind(row.0).bind(next_state).bind(input_tokens).bind(output_tokens).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(DeploymentDiagnosticUsageEvent { id: updated.0, deployment_catalog_entity_id: updated.1, operation_id: updated.2, request_key: updated.3, origin: updated.4, request_state: updated.5, reserved_tokens: updated.6, input_tokens: updated.7, output_tokens: updated.8, created_at: updated.9, server_recorded_at: updated.10 })
    }

    async fn deployment_usage_window(&self, deployment_id: Uuid, window_seconds: i64) -> Result<DeploymentTokenBudgetSnapshot> {
        if window_seconds <= 0 {
            return Err(Error::InvalidInput("token window must be positive".into()));
        }
        let (now, history_started_at): (DateTime<Utc>, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT clock_timestamp(), (SELECT min(recorded_at) FROM (SELECT server_recorded_at AS recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 UNION ALL SELECT COALESCE(server_recorded_at, created_at) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1) history)"
        ).bind(deployment_id).fetch_one(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read deployment token budget clock: {error}")))?;
        type WindowRow = (Uuid, Uuid, Uuid, Uuid, String, String, Option<i64>, Option<i64>, Option<serde_json::Value>, bool, String, i64, i64, DateTime<Utc>, String);
        let rows: Vec<WindowRow> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key, origin, input_tokens, output_tokens, provider_usage, is_unknown, request_state, reserved_tokens, estimated_input_tokens, server_recorded_at, request_outcome \
             FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 \
               AND (request_state = 'reserved' OR server_recorded_at > CASE WHEN $3::double precision >= 10000000000.0 THEN '-infinity'::timestamptz \
                 ELSE $2 - make_interval(secs => $3::double precision) END \
               ) \
             ORDER BY server_recorded_at ASC"
        ).bind(deployment_id).bind(now).bind(window_seconds).fetch_all(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read deployment token budget: {error}")))?;
        let events = rows.into_iter().map(|row| DeploymentTokenUsageEvent {
            id: row.0, deployment_catalog_entity_id: row.1, repo_id: RepoId::new(row.2),
            agent_run_id: row.3, request_key: row.4, origin: row.5, input_tokens: row.6,
            output_tokens: row.7, provider_usage: row.8, is_unknown: row.9, request_state: row.10, request_outcome: row.14,
            reserved_tokens: row.11, estimated_input_tokens: row.12, server_recorded_at: row.13,
        }).collect();
        let diagnostic_events: Vec<DeploymentDiagnosticUsageEvent> = sqlx::query_as(
            "SELECT id, deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, created_at, server_recorded_at \
             FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 \
               AND (request_state = 'reserved' OR server_recorded_at > CASE WHEN $3::double precision >= 10000000000.0 THEN '-infinity'::timestamptz ELSE $2 - make_interval(secs => $3::double precision) END) \
             ORDER BY COALESCE(server_recorded_at, created_at) ASC",
        ).bind(deployment_id).bind(now).bind(window_seconds).fetch_all(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read diagnostic deployment usage: {error}")))?;
        Ok(DeploymentTokenBudgetSnapshot { now, history_started_at, events, diagnostic_events })
    }

    async fn deployment_usage_history_started_at(&self, deployment_id: Uuid) -> Result<Option<DateTime<Utc>>> {
        sqlx::query_scalar("SELECT min(recorded_at) FROM (SELECT server_recorded_at AS recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 UNION ALL SELECT COALESCE(server_recorded_at, created_at) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1) history")
            .bind(deployment_id).fetch_one(&self.pool).await
            .map_err(|error| Error::Other(format!("failed to read deployment usage history start: {error}")))
    }
}
