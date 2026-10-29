//! `stats-dashboard` (REQ-SDB-001): the period counters of the statistics dashboard, read live from the tables
//! that already hold the facts -- no new table, no read-model (SDB-D2).
//!
//! The functions take the repositories to count as an explicit list: which repositories a caller may read is
//! decided by the caller (REQ-SDB-002, task 2.1), never here, so a count can never be wider than the list it was given.

use chrono::{DateTime, Utc};
use common::{Error, Result};
use sqlx::PgConnection;
use uuid::Uuid;

/// A half-open period: `from` is inside, `to` is not, so two adjacent periods never count one fact twice.
#[derive(Debug, Clone, Copy)]
pub struct Period {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

/// The period counters of REQ-SDB-001, without the agent count (task 1.3 owns it with the per-agent split).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PeriodCounters {
    /// Done tasks someone claimed (SDB-D7): a task closed by adopting an already ticked `tasks.md` line has no `claimed_at` and is not work.
    pub tasks_done: i64,
    /// Of those, the ones under a `kind = 'spec'` repository change.
    pub tasks_done_by_spec: i64,
    /// Of those, the ones under the `operations` change or under no change at all.
    pub tasks_done_outside_spec: i64,
    /// Spec changes archived in the period that have a repository change in one of the repositories.
    pub specs_implemented: i64,
    /// Merge requests merged into one of the repositories in the period.
    pub merge_requests_merged: i64,
}

fn db(what: &str, e: sqlx::Error) -> Error {
    Error::Other(format!("failed to count {what}: {e}"))
}

/// The done tasks the dashboard counts (SDB-D7), over `$1` repositories and the half-open period `$2..$3`. One definition for the
/// counters, the cycle time and the cost, so a task is never "done" for one number and not for another. A constant of this file only:
/// nothing a caller passes ends up in it.
const DONE_TASKS: &str = "t.repo_id = ANY($1)
           AND t.status = 'done'
           AND t.claimed_at IS NOT NULL
           AND t.completed_at >= $2 AND t.completed_at < $3";

pub async fn period_counters(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period) -> Result<PeriodCounters> {
    let tasks_query = format!(
        "SELECT count(*),
                count(*) FILTER (WHERE rc.kind = 'spec'),
                count(*) FILTER (WHERE rc.kind IS DISTINCT FROM 'spec')
         FROM agent_task t
         LEFT JOIN repository_change rc ON rc.id = t.repository_change_id
         WHERE {DONE_TASKS}"
    );
    let (tasks_done, tasks_done_by_spec, tasks_done_outside_spec): (i64, i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(tasks_query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| db("done tasks", e))?;

    let specs_implemented: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT sc.id)
         FROM spec_change sc
         JOIN repository_change rc ON rc.spec_change_id = sc.id
         WHERE rc.repo_id = ANY($1)
           AND sc.archived_at >= $2 AND sc.archived_at < $3",
    )
    .bind(repo_ids)
    .bind(period.from)
    .bind(period.to)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| db("implemented specs", e))?;

    let merge_requests_merged: i64 = sqlx::query_scalar(
        "SELECT count(*)
         FROM merge_request mr
         WHERE mr.target_repo_id = ANY($1)
           AND mr.status = 'merged'
           AND mr.merged_at >= $2 AND mr.merged_at < $3",
    )
    .bind(repo_ids)
    .bind(period.from)
    .bind(period.to)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| db("merged merge requests", e))?;

    Ok(PeriodCounters { tasks_done, tasks_done_by_spec, tasks_done_outside_spec, specs_implemented, merge_requests_merged })
}

/// A duration summarised the way SDB-D1 asks: the median and the p90 of the samples, never the mean -- a pause for a model limit or a
/// `start_not_before` makes a long outlier, and the mean follows it. Both are `None` when there is no sample, not zero.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DurationSummary {
    pub samples: i64,
    pub median_seconds: Option<f64>,
    pub p90_seconds: Option<f64>,
}

/// REQ-SDB-003: `claimed_at` to `completed_at` of the done tasks of [`DONE_TASKS`]. A task reopened for a new attempt had both cleared
/// (`agent_task.rs`, release and reopen), so its time runs from the new claim: the earlier attempt is not in it.
pub async fn cycle_time(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period) -> Result<DurationSummary> {
    let query = format!(
        "SELECT count(*),
                percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM (t.completed_at - t.claimed_at))),
                percentile_cont(0.9) WITHIN GROUP (ORDER BY extract(epoch FROM (t.completed_at - t.claimed_at)))
         FROM agent_task t
         WHERE {DONE_TASKS}"
    );
    let (samples, median_seconds, p90_seconds): (i64, Option<f64>, Option<f64>) = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| db("cycle time", e))?;
    Ok(DurationSummary { samples, median_seconds, p90_seconds })
}

/// REQ-SDB-004: `started_at` to `finished_at` of the `completed` runs that finished in the period. A run still `running`, or one that
/// failed or was cancelled, is not a duration of finished work.
pub async fn run_duration(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period) -> Result<DurationSummary> {
    let (samples, median_seconds, p90_seconds): (i64, Option<f64>, Option<f64>) = sqlx::query_as(
        "SELECT count(*),
                percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM (r.finished_at - r.started_at))),
                percentile_cont(0.9) WITHIN GROUP (ORDER BY extract(epoch FROM (r.finished_at - r.started_at)))
         FROM agent_run r
         WHERE r.repo_id = ANY($1)
           AND r.status = 'completed'
           AND r.started_at IS NOT NULL
           AND r.finished_at >= $2 AND r.finished_at < $3",
    )
    .bind(repo_ids)
    .bind(period.from)
    .bind(period.to)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| db("run duration", e))?;
    Ok(DurationSummary { samples, median_seconds, p90_seconds })
}

/// REQ-SDB-005: what the runs of the done tasks cost. Only reported usage is summed; a run that reported none is counted in
/// `runs_without_tokens` / `runs_without_cost` and adds nothing -- it is never read as zero. Every run of a task counts, whatever its
/// status: a failed attempt is part of the price of getting the task done (SDB-D9).
#[derive(Debug, Clone, Copy, PartialEq, Default, sqlx::FromRow)]
pub struct CostSummary {
    pub tasks: i64,
    /// Done tasks with no run at all (closed by a person): their cost is unknown, not zero.
    pub tasks_without_runs: i64,
    /// Tasks where some run reported no cost: their sum is a lower bound, so they stay out of the per-task median and p90.
    pub tasks_with_incomplete_cost: i64,
    pub runs: i64,
    pub runs_without_tokens: i64,
    pub runs_without_cost: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
    /// Median and p90 of the cost of one task, over the tasks whose every run reported a cost.
    pub cost_per_task_median_micros: Option<f64>,
    pub cost_per_task_p90_micros: Option<f64>,
}

pub async fn cost_per_task(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period) -> Result<CostSummary> {
    let query = format!(
        "WITH per_task AS (
             SELECT t.id,
                    count(r.id) AS runs,
                    count(r.id) FILTER (WHERE r.input_tokens IS NULL OR r.output_tokens IS NULL) AS no_tokens,
                    count(r.id) FILTER (WHERE r.reported_cost_micros IS NULL) AS no_cost,
                    COALESCE(sum(r.input_tokens) FILTER (WHERE r.input_tokens IS NOT NULL AND r.output_tokens IS NOT NULL), 0)::bigint AS input_tokens,
                    COALESCE(sum(r.output_tokens) FILTER (WHERE r.input_tokens IS NOT NULL AND r.output_tokens IS NOT NULL), 0)::bigint AS output_tokens,
                    COALESCE(sum(r.reported_cost_micros), 0)::bigint AS cost
             FROM agent_task t
             LEFT JOIN agent_run r ON r.agent_task_id = t.id
             WHERE {DONE_TASKS}
             GROUP BY t.id
         )
         SELECT count(*) AS tasks,
                count(*) FILTER (WHERE runs = 0) AS tasks_without_runs,
                count(*) FILTER (WHERE runs > 0 AND no_cost > 0) AS tasks_with_incomplete_cost,
                COALESCE(sum(runs), 0)::bigint AS runs,
                COALESCE(sum(no_tokens), 0)::bigint AS runs_without_tokens,
                COALESCE(sum(no_cost), 0)::bigint AS runs_without_cost,
                COALESCE(sum(input_tokens), 0)::bigint AS input_tokens,
                COALESCE(sum(output_tokens), 0)::bigint AS output_tokens,
                COALESCE(sum(cost), 0)::bigint AS cost_micros,
                percentile_cont(0.5) WITHIN GROUP (ORDER BY cost) FILTER (WHERE runs > 0 AND no_cost = 0) AS cost_per_task_median_micros,
                percentile_cont(0.9) WITHIN GROUP (ORDER BY cost) FILTER (WHERE runs > 0 AND no_cost = 0) AS cost_per_task_p90_micros
         FROM per_task"
    );
    sqlx::query_as::<_, CostSummary>(sqlx::AssertSqlSafe(query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| db("task cost", e))
}

/// REQ-SDB-001 / SDB-D1: throughput is the counters over the length of the period. `None` for a period of no length, never infinity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Throughput {
    pub tasks_done_per_day: f64,
    pub merge_requests_merged_per_day: f64,
}

pub fn throughput(counters: &PeriodCounters, period: Period) -> Option<Throughput> {
    let days = (period.to - period.from).num_seconds() as f64 / 86_400.0;
    (days > 0.0).then(|| Throughput {
        tasks_done_per_day: counters.tasks_done as f64 / days,
        merge_requests_merged_per_day: counters.merge_requests_merged as f64 / days,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, day, 12, 0, 0).unwrap()
    }

    /// REQ-SDB-001 / SDB-D7. The counters run against the real tables' shape in a scratch schema: `ephemeral_db_pool` is one database
    /// shared by every test of this binary, and a fixture of tasks in the real `agent_task` would show up in the others' counts.
    /// The scratch tables are the real ones (`LIKE`, no constraints, so no foreign keys to satisfy); `search_path` makes the
    /// function's unqualified table names resolve to them. The function under test is the production one, not a copy of its SQL.
    #[tokio::test]
    async fn period_counters_count_only_claimed_done_work_of_the_given_repositories_inside_the_period() {
        let pool = test_support::ephemeral_db_pool().await;
        let mut conn = pool.acquire().await.unwrap();
        let schema = format!("sdb_1_1_{}", Uuid::new_v4().simple());
        let mut setup = vec![format!("CREATE SCHEMA {schema}")];
        for table in ["agent_task", "repository_change", "spec_change", "merge_request"] {
            setup.push(format!("CREATE TABLE {schema}.{table} (LIKE public.{table} INCLUDING DEFAULTS)"));
        }
        // One held connection: `search_path` belongs to the session. `public` stays for types and functions.
        setup.push(format!("SET search_path TO {schema}, public"));
        for statement in setup {
            sqlx::query(sqlx::AssertSqlSafe(statement)).execute(&mut *conn).await.unwrap();
        }

        let (repo_a, repo_b) = (Uuid::new_v4(), Uuid::new_v4());
        let (spec_change, rc_spec, rc_ops) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let archived = |id: Uuid, when: Option<DateTime<Utc>>| {
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha, archived_at) VALUES ($1, $2, $2, $3, 'sha', $4)")
                .bind(id).bind(Uuid::new_v4()).bind(id.to_string()).bind(when)
        };
        let change = |id: Uuid, spec: Option<Uuid>, repo: Uuid, kind: &'static str| {
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, kind) VALUES ($1, $2, $3, $4)").bind(id).bind(spec).bind(repo).bind(kind)
        };
        archived(spec_change, Some(at(10))).execute(&mut *conn).await.unwrap();
        change(rc_spec, Some(spec_change), repo_a, "spec").execute(&mut *conn).await.unwrap();
        change(rc_ops, None, repo_a, "operations").execute(&mut *conn).await.unwrap();
        // Spec changes that must not count: archived but implemented only in the other repository, never archived, archived before the period.
        let (other_repo_spec, unarchived_spec, old_spec) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        archived(other_repo_spec, Some(at(10))).execute(&mut *conn).await.unwrap();
        change(Uuid::new_v4(), Some(other_repo_spec), repo_b, "spec").execute(&mut *conn).await.unwrap();
        archived(unarchived_spec, None).execute(&mut *conn).await.unwrap();
        change(Uuid::new_v4(), Some(unarchived_spec), repo_a, "spec").execute(&mut *conn).await.unwrap();
        archived(old_spec, Some(at(1) - chrono::Duration::days(40))).execute(&mut *conn).await.unwrap();
        change(Uuid::new_v4(), Some(old_spec), repo_a, "spec").execute(&mut *conn).await.unwrap();

        // (repo, status, claimed day, completed day, change)
        let task = |repo: Uuid, status: &'static str, claimed: Option<DateTime<Utc>>, completed: Option<DateTime<Utc>>, change: Option<Uuid>| {
            sqlx::query("INSERT INTO agent_task (id, repo_id, title, status, author_subject, claimed_at, completed_at, repository_change_id) VALUES ($1, $2, 't', $3, 'u', $4, $5, $6)")
                .bind(Uuid::new_v4()).bind(repo).bind(status).bind(claimed).bind(completed).bind(change)
        };
        let boundary = Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap();
        for (repo, status, claimed, completed, change) in [
            (repo_a, "done", Some(at(2)), Some(at(5)), Some(rc_spec)),        // counts, under a spec
            (repo_a, "done", Some(at(3)), Some(at(6)), Some(rc_spec)),        // counts, under a spec
            (repo_a, "done", Some(at(4)), Some(at(7)), Some(rc_ops)),         // counts, outside: operations change
            (repo_a, "done", Some(at(4)), Some(at(8)), None),                 // counts, outside: no change
            (repo_a, "done", None, Some(at(9)), Some(rc_spec)),               // closed by adopt, nobody claimed it
            (repo_a, "done", Some(at(1)), Some(at(1) - chrono::Duration::days(40)), Some(rc_spec)), // before the period
            (repo_a, "done", Some(at(1)), Some(boundary), Some(rc_spec)),     // exactly `to`: the end is outside
            (repo_a, "in_progress", Some(at(2)), None, Some(rc_spec)),        // not done
            (repo_a, "cancelled", Some(at(2)), Some(at(5)), Some(rc_spec)),   // a finished timestamp does not make it done: status decides
            (repo_b, "done", Some(at(2)), Some(at(5)), Some(rc_spec)),        // another repository
        ] {
            task(repo, status, claimed, completed, change).execute(&mut *conn).await.unwrap();
        }

        let mr = |target: Uuid, status: &'static str, merged: Option<DateTime<Utc>>| {
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject, status, merged_at) VALUES ($1, $2, 'master', $2, 'b', 't', 'u', $3, $4)")
                .bind(Uuid::new_v4()).bind(target).bind(status).bind(merged)
        };
        for (target, status, merged) in [
            (repo_a, "merged", Some(at(5))),                                   // counts
            (repo_b, "merged", Some(at(5))),                                   // another repository
            (repo_a, "open", Some(at(5))),                                     // a merge timestamp does not make it merged: status decides
            (repo_a, "closed", None),
            (repo_a, "merged", Some(at(1) - chrono::Duration::days(40))),      // before the period
        ] {
            mr(target, status, merged).execute(&mut *conn).await.unwrap();
        }

        let period = Period { from: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(), to: boundary };
        let counted = period_counters(&mut conn, &[repo_a], period).await;

        sqlx::query("SET search_path TO public").execute(&mut *conn).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE"))).execute(&mut *conn).await.unwrap();
        assert_eq!(
            counted.unwrap(),
            PeriodCounters { tasks_done: 4, tasks_done_by_spec: 2, tasks_done_outside_spec: 2, specs_implemented: 1, merge_requests_merged: 1 }
        );
    }

    /// `percentile_cont` interpolates in floating point: the last digits are the database's, the value is what is checked.
    fn close(got: Option<f64>, want: f64) {
        let got = got.expect("a percentile over a non-empty sample");
        assert!((got - want).abs() < 1e-6, "{got} is not {want}");
    }

    /// REQ-SDB-003, 004, 005 / SDB-D1, SDB-D9. Same scratch-schema shape as the counters test (see it for why). Five done tasks last 1h, 2h,
    /// 3h, 4h and 100h: the median is 3h and the mean would be 22h, so a mean in place of the median is a red test, not a different number
    /// nobody checks. Cost is built so that a run with no reported usage has to be told apart from a run that cost nothing.
    #[tokio::test]
    async fn speed_is_the_median_and_p90_and_an_unreported_cost_is_not_a_zero_cost() {
        let pool = test_support::ephemeral_db_pool().await;
        let mut conn = pool.acquire().await.unwrap();
        let schema = format!("sdb_1_2_{}", Uuid::new_v4().simple());
        let mut setup = vec![format!("CREATE SCHEMA {schema}")];
        for table in ["agent_task", "agent_run"] {
            setup.push(format!("CREATE TABLE {schema}.{table} (LIKE public.{table} INCLUDING DEFAULTS)"));
        }
        setup.push(format!("SET search_path TO {schema}, public"));
        for statement in setup {
            sqlx::query(sqlx::AssertSqlSafe(statement)).execute(&mut *conn).await.unwrap();
        }

        let (repo_a, repo_b) = (Uuid::new_v4(), Uuid::new_v4());
        let hours = |h: i64| chrono::Duration::hours(h);
        let task = |repo: Uuid, claimed: Option<DateTime<Utc>>, completed: DateTime<Utc>| {
            let id = Uuid::new_v4();
            (id, sqlx::query("INSERT INTO agent_task (id, repo_id, title, status, author_subject, claimed_at, completed_at) VALUES ($1, $2, 't', 'done', 'u', $3, $4)")
                .bind(id).bind(repo).bind(claimed).bind(completed))
        };
        // The five counted tasks.
        let mut counted = Vec::new();
        for h in [1, 2, 3, 4, 100] {
            let (id, insert) = task(repo_a, Some(at(2)), at(2) + hours(h));
            insert.execute(&mut *conn).await.unwrap();
            counted.push(id);
        }
        let [t1, t2, t3, t4, _t5] = counted[..] else { unreachable!() };
        // Done tasks that are not counted: nobody claimed it, another repository, completed before the period.
        for (repo, claimed, completed) in [(repo_a, None, at(9)), (repo_b, Some(at(2)), at(3)), (repo_a, Some(at(1) - chrono::Duration::days(41)), at(1) - chrono::Duration::days(40))] {
            task(repo, claimed, completed).1.execute(&mut *conn).await.unwrap();
        }

        // (repo, task, status, run seconds or none, finished day, input, output, cost)
        #[allow(clippy::type_complexity)]
        let runs: Vec<(Uuid, Option<Uuid>, &str, Option<i64>, DateTime<Utc>, Option<i64>, Option<i64>, Option<i64>)> = vec![
            (repo_a, Some(t1), "completed", Some(60), at(3), Some(100), Some(50), Some(10)),
            (repo_a, Some(t2), "completed", Some(120), at(3), Some(200), Some(100), Some(20)),
            (repo_a, Some(t2), "failed", Some(30), at(3), Some(10), Some(5), Some(5)),            // a failed attempt still costs
            (repo_a, Some(t3), "completed", Some(6000), at(3), None, None, None),                 // reported nothing
            (repo_a, Some(t4), "completed", Some(180), at(3), Some(300), Some(150), Some(30)),
            (repo_a, Some(t4), "completed", Some(240), at(3), Some(40), Some(20), None),          // tokens, but no cost
            (repo_b, None, "completed", Some(10), at(3), None, None, None),                       // another repository
            (repo_a, None, "completed", Some(10), at(1) - chrono::Duration::days(40), None, None, None), // finished before the period
            (repo_a, None, "completed", None, at(3), None, None, None),                           // never started
        ];
        for (repo, task_id, status, seconds, finished, input, output, cost) in runs {
            let started = seconds.map(|s| finished - chrono::Duration::seconds(s));
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status, started_at, finished_at, input_tokens, output_tokens, reported_cost_micros) VALUES ($1, $2, $3, 's', 'agent', 'h', $4, $5, $6, $7, $8, $9)")
                .bind(Uuid::new_v4()).bind(repo).bind(task_id).bind(status).bind(started).bind(finished).bind(input).bind(output).bind(cost)
                .execute(&mut *conn).await.unwrap();
        }
        // A run still going: no finish, so it has no duration.
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, status, started_at) VALUES ($1, $2, 's', 'agent', 'h', 'running', $3)")
            .bind(Uuid::new_v4()).bind(repo_a).bind(at(3)).execute(&mut *conn).await.unwrap();

        let period = Period { from: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(), to: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap() };
        let cycle = cycle_time(&mut conn, &[repo_a], period).await;
        let duration = run_duration(&mut conn, &[repo_a], period).await;
        let cost = cost_per_task(&mut conn, &[repo_a], period).await;
        let nothing = cycle_time(&mut conn, &[Uuid::new_v4()], period).await;

        sqlx::query("SET search_path TO public").execute(&mut *conn).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE"))).execute(&mut *conn).await.unwrap();

        // 1h, 2h, 3h, 4h, 100h: the median is the middle one, p90 sits 0.6 of the way from 4h to 100h.
        let cycle = cycle.unwrap();
        assert_eq!((cycle.samples, cycle.median_seconds), (5, Some(3.0 * 3600.0)));
        close(cycle.p90_seconds, 4.0 * 3600.0 + 0.6 * 96.0 * 3600.0);
        // 60s, 120s, 180s, 240s, 6000s; the failed, running, other-repository, earlier and never-started runs are not in it.
        let duration = duration.unwrap();
        assert_eq!((duration.samples, duration.median_seconds), (5, Some(180.0)));
        close(duration.p90_seconds, 240.0 + 0.6 * (6000.0 - 240.0));
        // No sample is no number, not zero.
        assert_eq!(nothing.unwrap(), DurationSummary { samples: 0, median_seconds: None, p90_seconds: None });
        // t1 = 10, t2 = 20 + 5 = 25 are the tasks whose every run reported a cost; t3 and t4 are lower bounds; t5 has no run.
        let cost = cost.unwrap();
        close(cost.cost_per_task_p90_micros, 10.0 + 0.9 * 15.0);
        assert_eq!(
            CostSummary { cost_per_task_p90_micros: None, ..cost },
            CostSummary {
                tasks: 5,
                tasks_without_runs: 1,
                tasks_with_incomplete_cost: 2,
                runs: 6,
                runs_without_tokens: 1,
                runs_without_cost: 2,
                input_tokens: 100 + 200 + 10 + 300 + 40,
                output_tokens: 50 + 100 + 5 + 150 + 20,
                cost_micros: 10 + 20 + 5 + 30,
                cost_per_task_median_micros: Some(17.5),
                cost_per_task_p90_micros: None,
            }
        );
    }

    #[test]
    fn throughput_is_the_count_over_the_days_of_the_period_and_absent_for_a_period_of_no_length() {
        let period = Period { from: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(), to: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap() };
        let counters = PeriodCounters { tasks_done: 62, merge_requests_merged: 31, ..PeriodCounters::default() };
        assert_eq!(throughput(&counters, period), Some(Throughput { tasks_done_per_day: 2.0, merge_requests_merged_per_day: 1.0 }));
        assert_eq!(throughput(&counters, Period { from: period.from, to: period.from }), None);
    }
}
