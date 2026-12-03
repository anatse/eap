//! managed-agent-operability 3.3 (REQ-MAR-013): close a Run that was made, never started, and outlived the abandonment
//! threshold, and revoke the grant it kept.
//!
//! `stale-created-runs` (REQ-SCR-001) already decided that a `created` Run older than
//! [`metadata::agent_run::ABANDONED_CREATED_RUN_HOURS`] stops holding back a task, a catalog entity or a start time -- but
//! nothing ever *ended* it: the Run stayed `created` forever and its grant stayed usable (live fact behind REQ-MAR-013:
//! 545 such Runs, 544 older than a day, 530 with an unrevoked agent PAT). This sweep closes that hole.
//!
//! The platform does it, not a controller: the Run and its grant are the platform's, and only the platform can answer "no
//! live managed intent owns this Run" from `managed_job_intent`/`managed_job_retry` in the same database. A Run under a live
//! intent is never touched -- a managed intent (`pending`, `run_created`, `job_created`) with an unexpired lease, a
//! `waiting_budget` intent whose `budget_retry_at` has not come, a retry still `reserved`/`run_created`/`job_created`, or a
//! retry whose own row was touched within the threshold.
//!
//! Two halves, both idempotent:
//!
//! * **Close.** The candidate predicate needs `status = 'created'`, and the terminal transition is a compare-and-swap on
//!   that same status, so a second pass finds nothing and a node racing another loses the CAS instead of writing a second
//!   event. The transition itself gives `finished_at`, the terminal evidence record and the task-history `run_finished`
//!   event (trigger `0194`), rather than this module writing any of them by hand.
//! * **Revoke.** A terminal Run keeps no live grant. Doing this as its own predicate -- and not only right after the
//!   transition -- means a revoke that failed on one pass is retried on the next one instead of leaving a usable grant on a
//!   closed Run forever. Revoking an already revoked grant is refused by the store (`revoked_at IS NULL` in the update), so a
//!   repeated pass does not touch it again.

use common::{Error, RepoId, Result};
use metadata::{AgentRunRepository, AgentRunStatus, AgentRunUsageReport};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// One pass closes and revokes at most this many Runs; the rest wait for the next tick, so a backlog never turns one sweep
/// into an unbounded burst.
const BATCH_SIZE: i64 = 200;

/// An hourly sweep is a conservative "catch the abandoned" cadence: the threshold it enforces is measured in days, so a
/// tighter tick would only re-read the same rows.
pub const DEFAULT_SWEEP_INTERVAL: Duration = Duration::from_secs(3600);

const CLOSED_SUMMARY: &str = "the Run never started and outlived the abandonment threshold; the sweep closed it and revoked its grant";
const CLOSED_OUTCOME: &str = "abandoned_created";

#[derive(Debug, sqlx::FromRow)]
struct StaleRun {
    id: Uuid,
    subject: String,
}

#[derive(Debug, sqlx::FromRow)]
struct LiveGrant {
    run_id: Uuid,
    repo_id: Uuid,
    subject: String,
    token_kind: String,
    grant_id: Uuid,
}

/// The abandoned-created-Run predicate, built from the same threshold and "abandoned" SQL that REQ-SCR-001 uses for "this
/// Run does not hold anything back", so the two answers about the same Run cannot drift apart.
fn abandoned_candidates_sql() -> String {
    let abandoned = metadata::agent_run::run_abandoned_sql("run");
    let hours = metadata::agent_run::ABANDONED_CREATED_RUN_HOURS;
    format!(
        "SELECT run.id, run.subject
           FROM agent_run run
          WHERE {abandoned}
            AND NOT EXISTS (
                 SELECT 1 FROM managed_job_intent intent
                  WHERE intent.run_id = run.id
                    AND ((intent.state IN ('pending', 'run_created', 'job_created') AND intent.lease_expires_at > now())
                      OR (intent.state = 'waiting_budget' AND COALESCE(intent.budget_retry_at, intent.updated_at) > now())))
            AND NOT EXISTS (
                 SELECT 1 FROM managed_job_retry retry
                  WHERE retry.child_run_id = run.id
                    AND retry.state IN ('reserved', 'run_created', 'job_created')
                    AND (retry.not_before IS NULL OR retry.not_before > now()
                      OR retry.updated_at > now() - interval '{hours} hours'))
          ORDER BY run.created_at
          LIMIT $1"
    )
}

/// Terminal Runs whose grant is still usable: the revoke half of the sweep, including the Runs earlier passes (or the
/// pre-sweep platform) closed without revoking anything.
const LIVE_GRANT_SQL: &str =
    "SELECT run.id AS run_id, run.repo_id, run.subject, run.token_kind, run.grant_id
       FROM agent_run run
       JOIN personal_access_token token ON token.id = run.grant_id
      WHERE run.status IN ('completed', 'failed', 'cancelled', 'timed_out')
        AND token.revoked_at IS NULL
      ORDER BY run.finished_at NULLS FIRST, run.created_at
      LIMIT $1";

/// One pass: close the abandoned `created` Runs, then revoke every live grant a terminal Run still holds. Returns how many
/// Runs this pass closed (the revokes are counted in their own log line).
pub async fn close_abandoned_created_runs(
    pool: &PgPool,
    runs: &dyn AgentRunRepository,
) -> Result<u64> {
    let stale: Vec<StaleRun> = sqlx::query_as(sqlx::AssertSqlSafe(abandoned_candidates_sql()))
        .bind(BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "abandoned created Run sweep could not read its candidates: {error}"
            ))
        })?;
    let mut closed = 0;
    for candidate in stale {
        let usage = AgentRunUsageReport {
            input_tokens: None,
            output_tokens: None,
            reported_cost_micros: None,
            usage_source: None,
        };
        match runs
            .transition(
                candidate.id,
                &candidate.subject,
                AgentRunStatus::Cancelled,
                Some(CLOSED_SUMMARY),
                Some(CLOSED_OUTCOME),
                &usage,
            )
            .await
        {
            Ok(_) => closed += 1,
            // The CAS says somebody else moved the Run first (started it, or another node closed it): their outcome stands,
            // and the Run is simply not this pass's business.
            Err(Error::Conflict(_)) | Err(Error::Forbidden(_)) => {
                tracing::debug!(run_id = %candidate.id, "an abandoned created Run moved before the sweep closed it")
            }
            Err(error) => {
                tracing::warn!(run_id = %candidate.id, %error, "an abandoned created Run could not be closed; the next pass retries")
            }
        }
    }

    let mut revoked = 0;
    let live: Vec<LiveGrant> = sqlx::query_as(LIVE_GRANT_SQL)
        .bind(BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|error| Error::Other(format!("abandoned created Run sweep could not read terminal Runs with a live grant: {error}")))?;
    for run in live {
        match auth::pat::revoke(pool, run.grant_id, &run.subject).await {
            Ok(()) => {
                crate::agent_runs::record_grant_revocation_in(
                    pool,
                    RepoId::new(run.repo_id),
                    &run.subject,
                    &run.token_kind,
                    run.run_id,
                    run.grant_id,
                )
                .await;
                revoked += 1;
            }
            Err(error) => tracing::warn!(
                %error,
                grant_id = %run.grant_id,
                run_id = %run.run_id,
                "a terminal Run keeps a live grant the sweep could not revoke; the next pass retries"
            ),
        }
    }
    if revoked > 0 {
        tracing::info!(revoked, "revoked live grants of terminal Agent Runs");
    }
    Ok(closed)
}

/// Spawns the hourly sweep. Every node may run it: the close is a CAS on `status` and the revoke is guarded by
/// `revoked_at IS NULL`, so concurrent passes converge instead of duplicating work.
pub fn spawn_scheduler(
    pool: PgPool,
    runs: Arc<dyn AgentRunRepository>,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            match close_abandoned_created_runs(&pool, runs.as_ref()).await {
                Ok(0) => tracing::debug!("abandoned created Run sweep found nothing to close"),
                Ok(closed) => tracing::info!(closed, "closed abandoned created Agent Runs"),
                Err(error) => {
                    tracing::error!(%error, "abandoned created Run sweep failed; Runs stay as they are for the next pass")
                }
            }
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use metadata::AgentTaskRepository;

    /// A `created` Run of a repository, aged on purpose, with the grant its creator kept.
    struct Seeded {
        run_id: Uuid,
        task_id: Uuid,
        grant_id: Option<Uuid>,
    }

    async fn repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("sweep-{}", id.as_uuid().simple()))
            .bind(format!("/tmp/sweep-{}", id.as_uuid().simple()))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn seed_created_run(
        pool: &PgPool,
        repo: RepoId,
        age_hours: i64,
        with_grant: bool,
    ) -> Seeded {
        let tasks = metadata::PostgresAgentTaskRepository::new(pool.clone());
        let title = format!("sweep-{age_hours}h");
        let task = tasks
            .create(
                Uuid::new_v4(),
                repo,
                &title,
                "",
                metadata::AgentTaskPriority::Normal,
                "alice",
                None,
                None,
                &[],
            )
            .await
            .unwrap();
        let subject = format!("sweep-owner-{}", Uuid::new_v4());
        let run_id = Uuid::new_v4();
        let grant_id = with_grant.then(Uuid::new_v4);
        // The Run is written first and the grant is bound after the token exists, the same two steps `create_agent_run`
        // takes (`agent_run.grant_id` and `personal_access_token.agent_run_id` reference each other).
        sqlx::query(
            "INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id, profile_id, profile_version, \
                                    status, created_at) \
             VALUES ($1, $2, $3, 'agent', 'sweep-test', $4, 'coder', 7, 'created', now() - make_interval(hours => $5::int))",
        )
        .bind(run_id)
        .bind(repo.as_uuid())
        .bind(&subject)
        .bind(task.id)
        .bind(age_hours)
        .execute(pool)
        .await
        .unwrap();
        if let Some(grant_id) = grant_id {
            sqlx::query(
                "INSERT INTO personal_access_token \
                 (id, subject, name, token_hash, kind, agent_run_id, scope_repo_ids) \
                 VALUES ($1, $2, 'agent-run-sweep', 'argon2-not-a-live-secret', 'agent', $3, ARRAY[$4]::uuid[])",
            )
            .bind(grant_id)
            .bind(&subject)
            .bind(run_id)
            .bind(repo.as_uuid())
            .execute(pool)
            .await
            .unwrap();
            sqlx::query("UPDATE agent_run SET grant_id = $1 WHERE id = $2")
                .bind(grant_id)
                .bind(run_id)
                .execute(pool)
                .await
                .unwrap();
        }
        Seeded {
            run_id,
            task_id: task.id,
            grant_id,
        }
    }

    async fn intent(
        pool: &PgPool,
        seeded: &Seeded,
        repo: RepoId,
        state: &str,
        lease_hours: i64,
        budget_retry_hours: Option<i64>,
    ) {
        sqlx::query(
            "INSERT INTO managed_job_intent \
             (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state, lease_expires_at, budget_retry_at) \
             VALUES ($1, $2, $3, $3, 'coder', 7, $4, $5, now() + make_interval(hours => $6::int), \
                     CASE WHEN $7::int IS NULL THEN NULL ELSE now() + make_interval(hours => $7::int) END)",
        )
        .bind(repo.as_uuid())
        .bind(seeded.task_id)
        .bind(format!("sweep-key-{}", seeded.run_id))
        .bind(seeded.run_id)
        .bind(state)
        .bind(lease_hours)
        .bind(budget_retry_hours)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn retry_waiting(pool: &PgPool, seeded: &Seeded, repo: RepoId, not_before_hours: i64) {
        let intent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version) \
             VALUES ($1, $2, $3, $3, 'coder', 7) RETURNING id",
        )
        .bind(repo.as_uuid())
        .bind(seeded.task_id)
        .bind(format!("sweep-retry-intent-{}", seeded.run_id))
        .fetch_one(pool)
        .await
        .unwrap();
        let parent_run = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status) VALUES ($1, $2, 'sweep-parent', 'agent', 'sweep-test', 'failed')")
            .bind(parent_run)
            .bind(repo.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO managed_job_retry \
             (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version, \
              root_profile_id, root_profile_version, state, not_before) \
             VALUES ($1, $2, $3, 2, $4, $5, $6, 'coder', 7, 'coder', 7, 'reserved', now() + make_interval(hours => $7::int))",
        )
        .bind(intent_id)
        .bind(repo.as_uuid())
        .bind(seeded.task_id)
        .bind(parent_run)
        .bind(seeded.run_id)
        .bind(format!("sweep-retry-{}", seeded.run_id))
        .bind(not_before_hours)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn status(
        pool: &PgPool,
        run_id: Uuid,
    ) -> (String, Option<DateTime<Utc>>, Option<String>) {
        sqlx::query_as("SELECT status, finished_at, outcome FROM agent_run WHERE id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn grant_revoked_at(pool: &PgPool, grant_id: Uuid) -> Option<DateTime<Utc>> {
        sqlx::query_scalar("SELECT revoked_at FROM personal_access_token WHERE id = $1")
            .bind(grant_id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn run_finished_events(pool: &PgPool, task_id: Uuid) -> Vec<serde_json::Value> {
        metadata::agent_task_event::list(pool, task_id, 0, 500)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "run_finished")
            .map(|event| event.data)
            .collect()
    }

    /// REQ-MAR-013, scenario "Суточный created Run убран": a `created` Run older than the threshold, with no live intent,
    /// is closed with `finished_at`, its task history says so, and its grant is revoked -- once, however many sweeps run.
    #[tokio::test]
    async fn an_abandoned_created_run_is_closed_and_its_grant_revoked_once() {
        let pool = test_support::ephemeral_db_pool().await;
        let runs = metadata::PostgresAgentRunRepository::new(pool.clone());
        let repo = repo(&pool).await;
        let stale = seed_created_run(&pool, repo, 25, true).await;
        let grant_id = stale.grant_id.unwrap();

        assert_eq!(close_abandoned_created_runs(&pool, &runs).await.unwrap(), 1);

        let (status, finished_at, outcome) = status(&pool, stale.run_id).await;
        assert_eq!(status, "cancelled");
        assert!(finished_at.is_some(), "a closed Run carries finished_at");
        assert_eq!(outcome.as_deref(), Some(CLOSED_OUTCOME));
        assert!(
            grant_revoked_at(&pool, grant_id).await.is_some(),
            "the grant a never-started Run kept is revoked"
        );

        let events = run_finished_events(&pool, stale.task_id).await;
        assert_eq!(
            events.len(),
            1,
            "the task history records the closure once: {events:#?}"
        );
        let first = events.first().expect("the closure event exists");
        assert_eq!(first.get("status"), Some(&serde_json::json!("cancelled")));
        assert_eq!(first.get("outcome"), Some(&serde_json::json!(CLOSED_OUTCOME)));

        // Idempotent: the second pass closes nothing, writes no second event, and does not revoke again.
        assert_eq!(close_abandoned_created_runs(&pool, &runs).await.unwrap(), 0);
        assert_eq!(run_finished_events(&pool, stale.task_id).await.len(), 1);
        assert!(grant_revoked_at(&pool, grant_id).await.is_some());
    }

    /// REQ-MAR-013's trap: a Run under a live intent is never closed by this sweep -- a fresh lease, a capacity wait, a
    /// retry that has not come due -- while a Run whose intent lost its lease long ago is. A younger Run is untouched
    /// whatever its intent says, and a Run created without a grant still closes.
    #[tokio::test]
    async fn a_live_intent_or_a_fresh_run_is_left_alone() {
        let pool = test_support::ephemeral_db_pool().await;
        let runs = metadata::PostgresAgentRunRepository::new(pool.clone());
        let repo = repo(&pool).await;

        let fresh = seed_created_run(&pool, repo, 1, true).await;
        let leased = seed_created_run(&pool, repo, 30, true).await;
        intent(&pool, &leased, repo, "job_created", 1, None).await;
        let capacity = seed_created_run(&pool, repo, 30, true).await;
        intent(&pool, &capacity, repo, "waiting_budget", -1, Some(2)).await;
        let retrying = seed_created_run(&pool, repo, 30, true).await;
        retry_waiting(&pool, &retrying, repo, 2).await;
        let expired_lease = seed_created_run(&pool, repo, 30, true).await;
        intent(&pool, &expired_lease, repo, "job_created", -1, None).await;
        let no_grant = seed_created_run(&pool, repo, 30, false).await;

        assert_eq!(
            close_abandoned_created_runs(&pool, &runs).await.unwrap(),
            2,
            "only the expired lease and the grantless Run are abandoned"
        );

        for (seeded, why) in [
            (&fresh, "a Run younger than the threshold"),
            (&leased, "a Run under a live intent lease"),
            (&capacity, "a Run waiting for model capacity"),
            (&retrying, "a Run behind a retry that has not come due"),
        ] {
            assert_eq!(
                status(&pool, seeded.run_id).await.0,
                "created",
                "{why} is left as it is"
            );
            assert!(
                grant_revoked_at(&pool, seeded.grant_id.unwrap())
                    .await
                    .is_none(),
                "{why} keeps its grant"
            );
        }
        assert_eq!(
            status(&pool, expired_lease.run_id).await.0,
            "cancelled",
            "an expired lease is not liveness"
        );
        assert!(
            status(&pool, no_grant.run_id).await.1.is_some(),
            "a Run created without a grant still closes"
        );
    }

    /// The revoke half stands on its own: a Run closed by an earlier pass (or by the platform before this sweep existed)
    /// whose grant is still usable loses it on the next pass, without a second closure.
    #[tokio::test]
    async fn a_terminal_run_keeps_no_live_grant() {
        let pool = test_support::ephemeral_db_pool().await;
        let runs = metadata::PostgresAgentRunRepository::new(pool.clone());
        let repo = repo(&pool).await;
        let closed = seed_created_run(&pool, repo, 30, true).await;
        sqlx::query("UPDATE agent_run SET status = 'cancelled', finished_at = now() WHERE id = $1")
            .bind(closed.run_id)
            .execute(&pool)
            .await
            .unwrap();

        assert_eq!(close_abandoned_created_runs(&pool, &runs).await.unwrap(), 0);
        assert!(
            grant_revoked_at(&pool, closed.grant_id.unwrap())
                .await
                .is_some(),
            "a closed Run's grant is revoked by the revoke half"
        );
        let provenance: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_provenance WHERE agent_run_id = $1 AND action = 'revoke_agent_run_grant'",
        )
        .bind(closed.run_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            provenance, 1,
            "the revocation is attributed like every other one"
        );
        assert_eq!(close_abandoned_created_runs(&pool, &runs).await.unwrap(), 0);
        let again: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_provenance WHERE agent_run_id = $1 AND action = 'revoke_agent_run_grant'",
        )
        .bind(closed.run_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            again, 1,
            "an already revoked grant is not revoked or attributed twice"
        );
    }
}
